(() => {
  const M = window.MUSIC;
  const $ = (id) => document.getElementById(id);
  // Music plays gapless and levelled; podcasts on their own element (deck-audio.js).
  const audio = new DeckAudio($("audio"), $("episodeAudio")), cassette = $("cassette");
  const labelArt = $("labelArt"), labelTitle = $("labelTitle"), labelArtist = $("labelArtist");
  const playBtn = $("playBtn");
  const scrub = $("scrub"), scrubFill = $("scrubFill"), curTime = $("curTime"), durTime = $("durTime");
  const app = $("app");
  const sidebar = document.querySelector(".sidebar");

  const streamUrl = (id) => M.streamBase + id;
  // Polymorphic source/art: a track plays from the music endpoints, an episode
  // (kind === "episode") from the podcast ones. Everything else in the player
  // works on these two helpers so the queue/deck can hold either.
  // An RSS episode that isn't downloaded yet streams straight from the feed's
  // audio URL while the download runs in the background.
  const canStreamRemote = (t) => t.kind === "episode" && t.status !== "ready"
    && t.source_type === "rss" && /^https?:/.test(t.source_url || "");
  // A song or episode kept on this device plays from there (offline.js), online or not.
  // Otherwise from its own link, which never changes, straight from the server's disk.
  const srcUrl = (t) => Offline.src(t) || (t.kind === "episode"
    ? (canStreamRemote(t) ? t.source_url : t.src || M.epStreamBase + t.id)
    : t.src || streamUrl(t.id));
  // Whether it can play right now: anything online, only what's on the device offline.
  const playableNow = (t) => navigator.onLine || !!Offline.src(t);
  // A row's cover, or the kind's icon in its place.
  const coverHtml = (src, icon) => src
    ? `<img class="browse-cover" src="${src}" alt="" loading="lazy" decoding="async">`
    : `<span class="browse-cover browse-cover--blank">${icon}</span>`;
  const coverFallback = (el, icon) =>
    el.querySelector("img")?.addEventListener("error", (e) => { e.target.outerHTML = coverHtml(null, icon); });
  const plural = (n, word) => `${n.toLocaleString("en-US")} ${word}${n === 1 ? "" : "s"}`;
  // A cover by its own link (kept for good; small for list rows), else by the song's id.
  const coverOf = (r, small) => r.cover && r.cover + (small ? "/small" : "");
  const artUrl = (t, small) => t.kind === "episode"
    ? (t.show_id ? M.epEpisodeCoverBase + t.id : null)
    : coverOf(t, small);
  // The line under a song's title: the show for an episode, else artist · album.
  const subLine = (t) => t.kind === "episode" ? (t.show || "Podcast")
    : [t.artist || "Unknown artist", t.album].filter(Boolean).join(" · ");
  const fmt = (s) => {
    if (!s || !isFinite(s)) return "0:00";
    s = Math.floor(s);
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
    const pad = (n) => String(n).padStart(2, "0");
    // Hours only when needed, so 3-min songs stay "3:14" and long episodes read "4:14:13".
    return h ? `${h}:${pad(m)}:${pad(sec)}` : `${m}:${pad(sec)}`;
  };

  // toast("Saved") or toast("Deleted …", { action: "Undo", onAction }) — a
  // toast with an action stays up longer so there's time to use it.
  function toast(msg, { action, onAction } = {}) {
    const t = document.createElement("div");
    t.className = "toast";
    t.setAttribute("role", "status");
    const text = document.createElement("span");
    text.textContent = msg;
    t.appendChild(text);
    const dismiss = () => { t.classList.remove("show"); setTimeout(() => t.remove(), 300); };
    if (action) {
      const b = document.createElement("button");
      b.className = "toast-action";
      b.textContent = action;
      b.addEventListener("click", (e) => { e.stopPropagation(); dismiss(); onAction(); });
      t.appendChild(b);
    }
    // On a phone it rises from the mini-player's top edge rather than covering it.
    const mini = document.querySelector(".mini:not([hidden])");
    const top = mini && mini.offsetParent && !app.classList.contains("deck-open") ? mini.getBoundingClientRect().top : innerHeight;
    t.style.bottom = `${Math.max(0, innerHeight - top)}px`;
    // On desktop it's centred under the deck, not the whole window (the library may be open).
    const deck = document.querySelector(".main");
    if (!matchMedia("(max-width: 640px)").matches && deck) { const r = deck.getBoundingClientRect(); t.style.left = `${r.left + r.width / 2}px`; }
    document.body.appendChild(t);
    requestAnimationFrame(() => t.classList.add("show"));
    setTimeout(dismiss, action ? 8000 : 3200);
  }

  // ---------- the back gesture ----------
  // Android's back (and the browser's) closes what's open, top layer first,
  // instead of leaving the app. History keeps one entry per open layer, put
  // back in line after every tap or key and whenever something opens.
  // (Live once the page has set up: the layers below are defined further on.)
  const layers = () => [   // topmost first: [is it open?, close it]
    [() => !$("confirmSlot").hidden, () => $("confirmCancel").click()],
    [() => albumEditing, () => dismissAlbum()],
    [() => !!editing, () => dismissEdit()],
    [() => !menu.hidden, closeMenu],
    [() => upnext.classList.contains("expanded"), () => setUpNext(false)],
    [() => app.classList.contains("immersive") && !isMobile() && !app.classList.contains("nav-collapsed"), () => app.classList.add("nav-collapsed")],
    [() => app.classList.contains("immersive"), () => DeckFX.setImmersive(false)],
    [() => isMobile() && app.classList.contains("deck-open"), closeDeck],
    [() => !$("dlList").hidden, () => setDlList(false)],
    [() => slotOpen(), closeSlot],
    [() => !!openSearchInput(), () => closeSearch(openSearchInput())],
    [() => !$("tracksView").hidden, () => $("backBtn").click()],
    [() => !$("browseView").hidden, () => $("browseBack").click()],
    [() => !$("episodesView").hidden, () => $("epBack").click()],
    [() => !$("shortlistView").hidden, () => $("slBack").click()],
  ];
  let historyLive = false, historyDepth = 0, ignoredPops = 0;
  function syncHistory() {
    if (!historyLive) return;
    const open = layers().filter(([isOpen]) => isOpen()).length;
    while (historyDepth < open) history.pushState({ tapesLayer: ++historyDepth }, "");
    if (historyDepth > open) { ignoredPops++; history.go(open - historyDepth); historyDepth = open; }
  }
  window.addEventListener("popstate", () => {
    if (ignoredPops) { ignoredPops--; return; }
    historyDepth = Math.max(0, historyDepth - 1);
    layers().find(([isOpen]) => isOpen())?.[1]();
    setTimeout(syncHistory, 0);
  });
  ["click", "keydown", "touchend"].forEach((ev) => document.addEventListener(ev, () => setTimeout(syncHistory, 0), true));

  // A confirmation, resolving true/false: a slot inside the open form it's about
  // (in place of the form's buttons), or else under the open list's bar.
  // `danger` colours the action red.
  function askConfirm(text, { detail = "", ok = "OK", danger = false } = {}) {
    return new Promise((resolve) => {
      const box = $("confirmSlot");
      $("confirmText").textContent = text;
      $("confirmDetail").textContent = detail;
      $("confirmOk").textContent = ok;
      $("confirmOk").classList.toggle("danger", danger);
      const form = !menu.hidden && menu.querySelector(".form-card");
      const actions = form && form.querySelector(":scope > .form-actions");
      if (form) { actions.hidden = true; form.appendChild(box); }
      else {
        const bar = [...document.querySelectorAll(".sidebar .list-bar, .sidebar .lib-bar")].find((b) => b.offsetParent);
        (bar || document.querySelector(".sidebar")).after(box);
      }
      box.hidden = false;
      $("confirmOk").focus({ preventScroll: true });
      syncHistory();
      const done = (v) => {
        box.hidden = true;
        if (actions) actions.hidden = false;
        $("confirmOk").onclick = $("confirmCancel").onclick = null;
        document.removeEventListener("keydown", onKey, true);
        resolve(v);
      };
      const onKey = (e) => {
        if (e.key === "Escape") { e.stopPropagation(); done(false); }
        if (e.key === "Enter") { e.preventDefault(); done(true); }
      };
      $("confirmOk").onclick = () => done(true);
      $("confirmCancel").onclick = () => done(false);
      document.addEventListener("keydown", onKey, true);
    });
  }
  // Both throw on a non-2xx or network failure so callers (and the global
  // unhandledrejection handler) can surface it instead of silently dying. The
  // error carries the server's plain-language message as .userMessage.
  async function failure(r, what) {
    const err = new Error(`${what} → ${r.status}`);
    err.status = r.status;
    try { err.userMessage = (await r.json()).error; } catch (_) { /* not JSON */ }
    return err;
  }
  async function jget(u) {
    const r = await fetch(u);
    if (!r.ok) throw await failure(r, `GET ${u}`);
    return r.json();
  }
  async function jsend(u, m, b) {
    const r = await fetch(u, {
      method: m, headers: { "Content-Type": "application/json" }, body: b ? JSON.stringify(b) : null,
    });
    if (!r.ok) throw await failure(r, `${m} ${u}`);
    return r;
  }
  const errText = (e, fallback) => (e && e.userMessage) || fallback;

  // ---------- icons (inline SVG, currentColor) ----------
  // Replaces the mismatched unicode glyphs. Stroke icons by default; `filled`
  // for solid media glyphs. Sized via CSS (.icn) per container, centred by flex.
  const svgIcon = (inner, filled) =>
    `<svg class="icn" viewBox="0 0 24 24" ${filled
      ? 'fill="currentColor" stroke="none"'
      : 'fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"'} aria-hidden="true">${inner}</svg>`;
  const ICONS = {
    play: svgIcon('<path d="M7 4.4a1 1 0 0 1 1.5-.87l12.5 7.6a1 1 0 0 1 0 1.74L8.5 20.47A1 1 0 0 1 7 19.6z"/>', true),
    pause: svgIcon('<rect x="6.5" y="5" width="3.8" height="14" rx="1.3"/><rect x="13.7" y="5" width="3.8" height="14" rx="1.3"/>', true),
    prev: svgIcon('<rect x="5.5" y="5" width="2.6" height="14" rx="1"/><path d="M20 5.7a.7.7 0 0 0-1.08-.59L9.8 11.4a.7.7 0 0 0 0 1.2l9.12 6.3A.7.7 0 0 0 20 18.3z"/>', true),
    next: svgIcon('<path d="M4 5.7a.7.7 0 0 1 1.08-.59l9.12 6.29a.7.7 0 0 1 0 1.2l-9.12 6.3A.7.7 0 0 1 4 18.3z"/><rect x="15.9" y="5" width="2.6" height="14" rx="1"/>', true),
    plus: svgIcon('<path d="M12 5v14M5 12h14"/>'),
    more: svgIcon('<circle cx="5" cy="12" r="1.7"/><circle cx="12" cy="12" r="1.7"/><circle cx="19" cy="12" r="1.7"/>', true),
    shuffle: svgIcon('<path d="M2 18h1.4c1.3 0 2.5-.6 3.3-1.7l6.1-8.6c.7-1.1 2-1.7 3.3-1.7H22"/><path d="m18 2 4 4-4 4"/><path d="M2 6h1.9c1.5 0 2.9.9 3.6 2.2"/><path d="M22 18h-5.9c-1.3 0-2.6-.7-3.3-1.8l-.5-.8"/><path d="m18 14 4 4-4 4"/>'),
    repeat: svgIcon('<path d="m17 2 4 4-4 4"/><path d="M3 11v-1a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/>'),
    repeatOne: svgIcon('<path d="m17 2 4 4-4 4"/><path d="M3 11v-1a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/><path d="M11 10h1v4"/>'),
    list: svgIcon('<path d="M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01"/>'),
    device: svgIcon('<rect x="6" y="2.5" width="12" height="19" rx="2.5"/><path d="M12 8v6.5m-3-3 3 3 3-3"/>'),
    chevronUp: svgIcon('<path d="m6 15 6-6 6 6"/>'),
    back15: svgIcon('<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/><text x="12" y="15.5" font-size="7.5" font-family="Inter, sans-serif" font-weight="700" text-anchor="middle" fill="currentColor" stroke="none">15</text>'),
    fwd30: svgIcon('<path d="M21 12a9 9 0 1 1-3-6.7L21 8"/><path d="M21 3v5h-5"/><text x="12" y="15.5" font-size="7.5" font-family="Inter, sans-serif" font-weight="700" text-anchor="middle" fill="currentColor" stroke="none">30</text>'),
    note: svgIcon('<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>'),
    disc: svgIcon('<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5"/>'),
    artist: svgIcon('<path d="M12 2a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z"/><path d="M19 10v1a7 7 0 0 1-14 0v-1"/><path d="M12 18v4"/>'),
    tape: svgIcon('<rect x="2" y="5" width="20" height="14" rx="2"/><circle cx="8" cy="11" r="2"/><circle cx="16" cy="11" r="2"/><path d="M10 11h4M6 19l2-4h8l2 4"/>'),
    podcast: svgIcon('<circle cx="12" cy="11" r="2"/><path d="M8.5 15.5a5 5 0 1 1 7 0"/><path d="M5.6 18.4a9 9 0 1 1 12.8 0"/><path d="M12 13v8"/>'),
    check: svgIcon('<circle cx="12" cy="12" r="9"/><path d="m8 12 3 3 5-6"/>'),
    circleO: svgIcon('<circle cx="12" cy="12" r="9"/>'),
    x: svgIcon('<path d="M18 6 6 18M6 6l12 12"/>'),
    search: svgIcon('<circle cx="11" cy="11" r="6.5"/><path d="m20 20-4.2-4.2"/>'),
    radio: svgIcon('<circle cx="12" cy="12" r="2"/><path d="M16.2 7.8a6 6 0 0 1 0 8.5M7.8 16.2a6 6 0 0 1 0-8.5M19.1 4.9a10 10 0 0 1 0 14.2M4.9 19.1a10 10 0 0 1 0-14.2"/>'),
    grip: svgIcon('<circle cx="9" cy="6" r="1.4"/><circle cx="15" cy="6" r="1.4"/><circle cx="9" cy="12" r="1.4"/><circle cx="15" cy="12" r="1.4"/><circle cx="9" cy="18" r="1.4"/><circle cx="15" cy="18" r="1.4"/>', true),
    chevronLeft: svgIcon('<path d="m15 18-6-6 6-6"/>'),
    chevronDown: svgIcon('<path d="m6 9 6 6 6-6"/>'),
    library: svgIcon('<path d="M4 6h16M4 12h16M4 18h16"/>'),
    link: svgIcon('<path d="M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7"/><path d="M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7"/>'),
    arrowRight: svgIcon('<path d="M5 12h14M13 6l6 6-6 6"/>'),
    tick: svgIcon('<path d="M5 12.5l4.5 4.5L19 7.5"/>'),
  };

  let shelf = [];         // tapes
  let view = [];          // tracks currently shown (browsing)
  let queue = [];         // tracks being played (play order)
  let baseQueue = [];     // queue in source order, before shuffle
  let qi = -1;            // index into queue
  let lastPlayed = null;  // for play-count dedupe
  let currentTape = null; // { key, name, kind }
  let currentSort = "default";
  // How All Tracks and Singles can be ordered (the tape's ⋯ menu).
  const SORTS = [["default", "By artist"], ["added", "Recently added"], ["played", "Recently played"], ["most", "Most played"]];
  let shuffleOn = localStorage.getItem("tapes-shuffle") === "1";
  let repeatMode = shuffleOn ? "off" : localStorage.getItem("tapes-repeat") || "off"; // off | all | one: never with shuffle
  let trackParent = "shelf";  // where tracks-view "back" returns: shelf | albums | artists
  let browseRows = [];        // current album/artist browse list
  let currentBrowse = null;   // "albums" | "artists" | null
  let navToken = 0;           // bumped per view-open; a slow load bails if superseded
  let showsData = null;       // last /api/podcast/shows payload
  let currentShow = null;     // show whose episodes are open (null = loose)
  let showActions = { refreshable: false, deletable: false };   // what the open show's ⋯ offers
  let episodes = [];          // episodes currently shown
  const pendingPlays = {};    // episode_id -> {list, i} awaiting download-then-play

  // ---------- shelf ----------
  const shelfSep = () => {
    const sep = document.createElement("li");
    sep.className = "shelf-sep";
    sep.setAttribute("aria-hidden", "true");
    return sep;
  };
  // The shelf draws from the last copy at once, then again only if the server's differs.
  async function loadShelf() {
    const had = await lastCopy("api/playlists");
    if (had) drawShelf(had);
    const fresh = await jget("api/playlists").catch((e) => { if (!had) throw e; return had; });
    if (!had || JSON.stringify(fresh) !== JSON.stringify(had)) drawShelf(fresh);
  }
  function drawShelf(data) {
    shelf = data;
    const all = shelf.find((x) => x.key === "all");
    $("firstRun").hidden = !(all && all.count === 0 && !shelf.some((x) => x.kind === "user"));
    const list = $("shelfList");
    list.innerHTML = "";
    const icon = { all: ICONS.list, singles: ICONS.note, albums: ICONS.disc, artists: ICONS.artist,
                   device: ICONS.device };
    // What's kept on this device, when anything is: its list lives here, so it opens offline.
    const kept = Offline.count();
    const shelves = kept ? [...shelf.filter((x) => x.kind !== "user"), { key: "device", name: "On this device", kind: "device", count: kept },
                            ...shelf.filter((x) => x.kind === "user")] : shelf;
    // "Because you played" sits between the auto shelves and the user's own tapes, divided from both.
    const because = document.createElement("li");
    because.className = "because";
    because.hidden = true;
    shelves.forEach((s) => {
      if (!because.isConnected && s.kind === "user") list.append(because, shelfSep());
      const li = document.createElement("li");
      li.tabIndex = 0;   // reachable by Tab; Enter opens or plays it
      li.className = "shelf-row";
      li.dataset.kind = s.kind;
      li.innerHTML = `<span class="shelf-ico">${icon[s.key] || ICONS.tape}</span>
        <span class="shelf-name"></span><span class="shelf-count">${s.count}</span>`;
      li.querySelector(".shelf-name").textContent = s.name;
      li.addEventListener("click", () =>
        s.kind === "browse" ? openBrowse(s.key) : openTape(s.key, s.name, s.kind));
      list.appendChild(li);
    });
    if (!because.isConnected) list.appendChild(because);
    fillBecause(because);
    // The top of the shortlist, right where you look: what you play that you don't own.
    const history = document.createElement("li");
    history.className = "history";
    history.hidden = true;
    because.after(history);
    fillHistory(history);
  }
  async function fillBecause(box) {
    const rows = await jget("api/because").catch(() => []);
    if (!rows.length || !box.isConnected) return;
    box.innerHTML = `<div class="shelf-sep" aria-hidden="true"></div>`;
    rows.forEach((row) => {
      const head = document.createElement("div");
      head.className = "because-head";
      head.innerHTML = "Because you played <b></b>";
      head.querySelector("b").textContent = row.seed;
      const cards = document.createElement("div");
      cards.className = "because-cards";
      row.tracks.forEach((t, i) => {
        const card = document.createElement("button");
        card.type = "button";
        card.className = "because-card";
        card.innerHTML = `${coverHtml(artUrl(t), ICONS.note)}<span class="browse-name"></span><span class="browse-sub"></span>`;
        coverFallback(card, ICONS.note);
        card.querySelector(".browse-name").textContent = t.title;
        card.querySelector(".browse-sub").textContent = t.artist || "";
        card.addEventListener("click", () => playFromList(row.tracks, i));
        cards.appendChild(card);
      });
      box.append(head, cards);
    });
    box.hidden = false;
  }

  // ---------- the shortlist: your history, ranked, with what you own marked ----------
  // The shelf's box and the full list read the same rows; Rip opens the search slot
  // pre-filled, so a song you play but don't own is one tap from being ripped.
  let historyRows = null;
  async function fillHistory(box) {
    const data = await (historyRows ||= jget("api/shortlist?tab=songs&owned=0&limit=5").catch(() => null));
    if (!data?.rows?.length || !box.isConnected) return;
    box.innerHTML = `<div class="shelf-sep" aria-hidden="true"></div>`;
    const head = document.createElement("div");
    head.className = "because-head";
    head.textContent = "From your history, not owned";
    box.appendChild(head);
    data.rows.forEach((r) => box.appendChild(slRow(r)));
    const more = document.createElement("div");
    more.className = "hit-more";
    more.tabIndex = 0;
    more.textContent = "Full shortlist ›";
    more.addEventListener("click", () => openShortlist());
    box.appendChild(more);
    box.hidden = false;
  }
  // A shortlist row's second line: the artist, how much it's played, and (in the
  // full list) how many recordings that is and since when.
  const playLine = (r) => [r.artist, plural(r.plays, "play")].filter(Boolean).join(" · ");
  const fullLine = (r) => [playLine(r), plural(r.songs, "song"), r.since && `since ${r.since}`].filter(Boolean).join(" · ");
  // What a row says you already have, and the button that rips what you don't.
  function haveMark() {
    const have = document.createElement("span");
    have.className = "have";
    have.title = "In your library";
    have.innerHTML = ICONS.check;
    return have;
  }
  function ripBtn(onClick) {
    const rip = document.createElement("button");
    rip.type = "button";
    rip.className = "btn btn-act";
    rip.textContent = "Rip";
    rip.addEventListener("click", (e) => { e.stopPropagation(); onClick(); });
    return rip;
  }

  // One shortlist row: the shelf's is short, the full list's is ranked, with "Have it".
  function slRow(r, rank) {
    const row = document.createElement(rank ? "li" : "div");
    row.className = "browse-row sl-row";
    row.innerHTML = (rank ? `<span class="sl-rank"></span>` : "")
      + `${coverHtml(null, ICONS.note)}<span class="browse-meta"><span class="browse-name"></span><span class="browse-sub"></span></span>`;
    if (rank) row.querySelector(".sl-rank").textContent = rank;
    row.querySelector(".browse-name").textContent = r.name;
    row.querySelector(".browse-sub").textContent = rank ? fullLine(r) : playLine(r);
    if (r.owned) {
      row.appendChild(haveMark());
      return row;
    }
    const acts = document.createElement("span");
    acts.className = "sl-acts";
    acts.appendChild(ripBtn(() => ripSearch(r)));
    if (rank) {
      const dismiss = document.createElement("button");
      dismiss.type = "button";
      dismiss.className = "btn btn-ghost";
      dismiss.textContent = "Have it";
      dismiss.addEventListener("click", async (e) => {
        e.stopPropagation();
        try { await jsend("api/dismiss", "POST", { kind: slTab, artist: r.artist, name: r.name }); }
        catch (err) { console.error(err); toast(errText(err, "Couldn't take it off the list.")); return; }
        historyRows = null;
        row.remove();
      });
      acts.appendChild(dismiss);
    }
    row.appendChild(acts);
    return row;
  }

  function ripSearch(r) {
    if (currentView !== "shelf") showView("shelf");   // the hits take the shelf's place
    openSlot("search");
    slotInput.value = [r.artist, r.name].filter(Boolean).join(" ");
    runSearch(null, 0, true);
  }

  let slTab = "songs", slToken = 0;
  async function openShortlist() {
    const tok = ++slToken;
    closeSlot();
    let data;
    try { data = await jget(`api/shortlist?tab=${slTab}&coverage=1`); }
    catch (e) { console.error(e); toast(errText(e, "Couldn't load the shortlist.")); return; }
    if (tok !== slToken) return;
    const cov = data.coverage;
    $("slMeterFill").style.width = `${cov.pct}%`;
    $("slMeterText").textContent =
      `${cov.pct}% of your listening owned · ${plural(cov.songs, "song")} played · ${cov.owned_songs.toLocaleString("en-US")} in your library`;
    const el = $("shortlistList");
    el.innerHTML = "";
    if (!data.rows.length) {
      el.innerHTML = `<div class="empty-note"></div>`;
      el.firstChild.textContent = "No imported listening history.";
    }
    data.rows.forEach((r, i) => el.appendChild(slRow(r, i + 1)));
    showView("shortlist");
  }

  // ---------- top-level Music / Podcasts mode ----------
  let mode = "music";
  function setMode(m) {
    mode = m;
    $("modeMusic").classList.toggle("active", m === "music");
    $("modePods").classList.toggle("active", m === "podcasts");
    $("modeMusic").setAttribute("aria-selected", String(m === "music"));
    $("modePods").setAttribute("aria-selected", String(m === "podcasts"));
    closeSlot();
    if (m === "music") showView("shelf");
    else openPodcasts();
  }

  // The last sort picked on each shelf, remembered on this device.
  function savedSort(key) {
    let v = null;
    try { v = localStorage.getItem(`tapes-sort-${key}`); } catch (_) { /* private mode */ }
    return SORTS.some(([k]) => k === v) ? v : "default";
  }

  async function openTape(key, name, kind) {
    const tok = ++navToken;
    const sortable = key === "all" || key === "singles";
    currentSort = sortable ? savedSort(key) : "default";
    const data = key === "device" ? Offline.tracks()
      : await quickGet(`api/playlists/${key}/tracks?sort=${currentSort}`, tok, (fresh) => {
        view = fresh; applySearch(); Offline.syncTape(key, fresh);
      });
    if (tok !== navToken) return;   // a newer view opened while we waited
    currentTape = { key, name, kind, sortable };
    view = data;
    setTapeMeta(null);
    const titleEl = $("tapeTitle");
    titleEl.textContent = name;
    titleEl.contentEditable = "false";
    titleEl.classList.toggle("editable", kind === "user");
    titleEl.onclick = kind === "user" ? () => startTitleEdit((name) =>
      jsend(`api/playlists/${key}`, "PATCH", { name }).then(() => {
        if (currentTape) currentTape.name = name;
        loadShelf();
        toast(`Renamed to “${name}”`);
        return name;
      }).catch((e) => { toast(errText(e, "Couldn't rename the tape.")); throw e; })) : null;
    trackParent = "shelf";
    setListBar("Tapes");
    renderTracks(view);
    showView("tracks");
  }

  // ---------- loading + long lists ----------
  // A view that takes more than a moment to load dims the library and shows a
  // thin bar, instead of looking like the tap did nothing.
  let loadingCount = 0, loadingTimer = null;
  function whileLoading(p) {
    loadingCount++;
    if (!loadingTimer) loadingTimer = setTimeout(() => sidebar.classList.add("loading"), 150);
    return p.finally(() => {
      if (--loadingCount) return;
      clearTimeout(loadingTimer); loadingTimer = null;
      sidebar.classList.remove("loading");
    });
  }
  const navGet = (url) => whileLoading(jget(url));

  // A list opened before shows at once from its last copy (the service worker keeps one),
  // then catches up when the network answers: away from home, over Tailscale, that can take
  // a second or two, and the slot would sit open and empty. `update` gets the fresh list
  // only if it changed and the view is still the one that asked.
  async function lastCopy(u) {
    try {
      const r = await caches.match(new URL(u, location.href).href, { ignoreVary: true });
      return r ? await r.json() : null;
    } catch (_) { return null; }   // no Cache API (not a secure origin) or a bad copy
  }
  async function quickGet(u, tok, update) {
    const had = await lastCopy(u);
    if (!had) return navGet(u);
    jget(u).then((fresh) => {
      if (tok === navToken && JSON.stringify(fresh) !== JSON.stringify(had)) update(fresh);
    }).catch(() => {});   // offline: the copy stands
    return had;
  }

  // Build a long list a chunk at a time: the first rows straight away, the
  // rest as the end of the list scrolls into view.
  // The first rows a screen needs go in at once, the rest of the first chunk just
  // after (so opening a long list doesn't stall its motion); el.fillNow() puts
  // them in straight away when something needs them sooner (a remembered scroll).
  const CHUNK = 150, FIRST = 40;
  function renderInChunks(el, items, makeRow, after) {
    let n = 0, later = 0;
    const more = (count = CHUNK) => {
      clearTimeout(later);
      el.querySelector(":scope > .list-more")?.remove();
      const frag = document.createDocumentFragment();
      const end = Math.min(items.length, n + count);
      for (; n < end; n++) frag.appendChild(makeRow(items[n], n));
      el.appendChild(frag);
      if (after) after();
      if (n < items.length) watch();
    };
    el.fillNow = () => { if (n < Math.min(items.length, CHUNK)) more(CHUNK - n); };
    const watch = () => {
      const sentinel = document.createElement("li");
      sentinel.className = "list-more"; sentinel.setAttribute("aria-hidden", "true");
      el.appendChild(sentinel);
      const io = new IntersectionObserver((entries) => {
        if (!entries.some((x) => x.isIntersecting)) return;
        io.disconnect(); sentinel.remove(); more();
      }, { rootMargin: "600px 0px" });
      io.observe(sentinel);
    };
    more(FIRST);
    const idle = window.requestIdleCallback || ((f) => setTimeout(f, 0));
    if (n < items.length) later = setTimeout(() => idle(() => { if (el.isConnected && n < CHUNK) more(CHUNK - n); }, { timeout: 1000 }), 600);
  }
  function debounce(fn, ms) {
    let t = null;
    return (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); };
  }

  // ---------- view switching ----------
  // Going into a list, a dark slot opens under the tapped row with the list in it;
  // row and slot rise until the row clicks into the bar. Back runs in reverse.
  // Drawn with copies on a stage over the sidebar.
  const LIST_TITLE = { tracks: "tapeTitle", browse: "browseTitle", episodes: "showTitle", shortlist: "slTitle" };
  const LIST_VIEW = { tracks: "tracksView", browse: "browseView", episodes: "episodesView", shortlist: "shortlistView" };
  const LIST_ID = { shelf: "shelfList", podcasts: "showList", tracks: "trackList", browse: "browseList", episodes: "episodeList", shortlist: "shortlistList" };
  let currentView = "shelf", currentShown = "shelf", pending = null;
  const reducedMotion = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
  const motionOff = () => reducedMotion() || !Element.prototype.animate;
  const rowLabel = (row) => row?.querySelector(".shelf-name, .browse-name");
  const rowKey = (li) => li.dataset.id || li.dataset.job || "";   // a song, episode or download
  const ease = (v) => getComputedStyle(document.documentElement).getPropertyValue(v).trim();
  const durMs = (v) => parseFloat(ease(v));   // a duration token, in ms
  // The spring's sampled stops (the values inside --ease-spring's linear()).
  const springStops = () => (ease("--ease-spring").match(/-?[\d.]+(?=\s*(?:,|\)|$))/g) || ["0", "1"]).map(Number);
  const surface = (which) => getComputedStyle(sidebar).getPropertyValue(which).trim();
  const shutting = (extra) => ({ duration: parseFloat(ease("--dur-shut")), easing: ease("--ease-shut"), fill: "forwards", ...extra });   // every drawer closes alike
  // A tall slot gets more time than a small one (with the square root of its
  // height), so it never races: small ones keep the base time.
  const forHeight = (h, base, most) => Math.round(Math.min(most, Math.max(base, base * 0.55 + 9.5 * Math.sqrt(h))));
  // The shared spring (tokens.css); the detent curve where linear() isn't supported.
  const SPRING = CSS.supports("animation-timing-function", "linear(0, 1)") ? ease("--ease-spring") : null;
  const tick = () => { try { navigator.vibrate?.(10); } catch (_) { /* not on this device */ } };
  // Where an element sits within the sidebar.
  function inSidebar(el) {
    const s = sidebar.getBoundingClientRect(), r = el.getBoundingClientRect();
    return { top: r.top - s.top, bottom: r.bottom - s.top, left: r.left - s.left, height: r.height };
  }
  const stripIds = (el) => { el.querySelectorAll("[id]").forEach((n) => n.removeAttribute("id")); el.removeAttribute("id"); return el; };
  // The copies hold only what's on screen: a hidden view, or rows scrolled out of
  // sight, would cost cloning and layout at the very moment the motion starts.
  const onScreen = (el) => !el.hidden && getComputedStyle(el).display !== "none";
  function trimRows(orig, copy) {
    const top = orig.scrollTop - orig.clientHeight, bottom = orig.scrollTop + orig.clientHeight * 2;
    const keep = [...orig.children].map((li) => li.offsetTop + li.offsetHeight >= top && li.offsetTop <= bottom);
    [...copy.children].forEach((li, i) => { if (keep[i] === false) li.remove(); });
    // what's left keeps its place: a spacer stands in for the rows above
    const first = keep.indexOf(true);
    if (first > 0) { const pad = document.createElement("li"); pad.style.cssText = `height:${orig.children[first].offsetTop}px;padding:0;margin:0;border:0`; pad.setAttribute("aria-hidden", "true"); copy.prepend(pad); }
  }
  function sidebarCopy() {
    const c = sidebar.cloneNode(false);
    for (const child of sidebar.children) if (onScreen(child)) c.appendChild(child.cloneNode(true));
    const lists = [...sidebar.querySelectorAll("ul")].filter((u) => u.offsetParent);
    [...c.querySelectorAll("ul")].forEach((u, i) => lists[i] && trimRows(lists[i], u));
    stripIds(c).classList.add("nav-copy");
    return c;
  }
  function listCopy(list) {
    const c = list.cloneNode(true);
    trimRows(list, c);
    stripIds(c).style.cssText = `left:${list.offsetLeft}px;width:${list.offsetWidth}px;height:${list.offsetHeight}px`;
    return c;
  }
  // Scroll positions, read before a swap and given to the copies.
  const scrollsOf = (root) => [...root.querySelectorAll("ul")].filter((u) => u.offsetParent).map((u) => u.scrollTop);
  const setScrolls = (root, v) => root.querySelectorAll("ul").forEach((u, i) => { u.scrollTop = v[i] || 0; });
  // The stage: the sidebar above and below a row, with a well between.
  function stage(copy, row) {
    const s = sidebar.getBoundingClientRect(), r = inSidebar(row), scrolls = scrollsOf(sidebar);
    const el = document.createElement("div");
    el.className = "nav-stage";
    el.style.cssText = `top:${s.top}px;left:${s.left}px;width:${s.width}px;height:${s.height}px`;
    const belt = document.createElement("div"), well = document.createElement("div"), above = copy, below = copy.cloneNode(true);
    belt.className = "nav-belt";
    well.className = "nav-well";
    // Full height from the start, under the copy below the row: the slot opens as
    // that copy slides down off it (a transform, which the GPU runs; animating the
    // well's height would lay the page out again on every frame).
    well.style.top = `${r.bottom}px`;
    well.style.height = `${s.height}px`;
    well.style.right = edge();   // leave the sidebar's border showing
    above.style.clipPath = `inset(0 0 calc(100% - ${r.bottom}px) 0)`;
    below.style.clipPath = `inset(${r.bottom}px 0 0 0)`;
    belt.append(above, well, below);
    el.appendChild(belt);
    document.body.appendChild(el);
    setScrolls(above, scrolls);
    setScrolls(below, scrolls);
    // The label travels on top of everything as its own piece; the copy's is hidden.
    const copyRow = above.querySelector("[data-nav-row]"), real = rowLabel(row), lr = inSidebar(real), cs = getComputedStyle(real);
    // Regular and bold stacked: the title's weight changes by crossfading the two
    // (animating font-weight would re-set the text on every frame).
    const label = document.createElement("div");
    label.className = "nav-label";
    label.innerHTML = '<span class="nav-w-regular"></span><span class="nav-w-bold"></span>';
    label.querySelectorAll("span").forEach((sp) => { sp.textContent = real.textContent; });
    label.style.cssText = `top:${lr.top}px;left:${lr.left}px;height:${lr.height}px;line-height:${lr.height}px;color:${cs.color};font-size:${cs.fontSize};font-weight:${cs.fontWeight};letter-spacing:${cs.letterSpacing}`;
    belt.appendChild(label);
    if (copyRow) rowLabel(copyRow).style.visibility = "hidden";
    const lean = Math.atan(new DOMMatrix(cs.transform === "none" ? undefined : cs.transform).c) * 180 / Math.PI;
    label.style.transform = `skewX(${lean}deg)`;
    return { el, belt, well, above, below, r, label, lean, rowBits: copyRow ? [...copyRow.children] : [] };
  }
  const centre = (r) => r.top + r.height / 2;
  // The moving title as its row draws it (leaning, the row's size) and as the list's
  // title (upright, the title's size, moved dx along), kept centred on its line.
  function looks(st, title, dx) {
    const k = parseFloat(getComputedStyle(title).fontSize) / parseFloat(st.label.style.fontSize), h = st.label.offsetHeight;
    return [
      { transform: `translate(0px, 0px) skewX(${st.lean}deg) scale(1)` },
      { transform: `translate(${dx}px, ${-(1 - k) * h / 2}px) skewX(0deg) scale(${k})` },
    ];
  }
  // The moving title from regular to bold (going in) or back (toBack).
  function crossfade(label, toBack, timing) {
    const [regular, bold] = label.children, shown = [{ opacity: 0 }, { opacity: 1 }], gone = [{ opacity: 1 }, { opacity: 0 }];
    regular.animate(toBack ? shown : gone, timing);
    bold.animate(toBack ? gone : shown, timing);
  }
  const edge = () => getComputedStyle(sidebar).borderRightWidth;
  // A copy of a list's bar, its title hidden (the moving label stands in for it).
  function barCopy(view, top) {
    const c = stripIds($(LIST_VIEW[view]).querySelector(".list-bar").cloneNode(true));
    c.classList.add("nav-bar-copy");
    c.style.top = `${top}px`;
    c.style.right = edge();
    c.querySelector(".tape-title").style.visibility = "hidden";
    return c;
  }
  // Back from a list with a drawer open (a menu, a form, its search) shuts that
  // first, then leaves: inner slot, then outer.
  document.addEventListener("click", async (e) => {
    const btn = e.target.closest(".back-btn");
    const view = btn?.closest(".tracks-view, .browse-view, .episodes-view");
    if (!view) return;
    const search = view.querySelector(".search-wrap:not([hidden]) input");
    const menuOpen = !menu.hidden && view.contains(menu);
    if (!menuOpen && !search) return;
    e.stopPropagation();
    if (editing && Object.keys(editChanges()).length) { await dismissEdit(); if (editing) return; }
    else if (albumEditing) { await dismissAlbum(); if (albumEditing) return; }
    else if (menuOpen) closeMenu();
    // A menu in the list rides along while it shuts (slideBack carries it); one
    // under the bar, or a search, finishes shutting first.
    const inList = menuOpen && [...view.querySelectorAll("ul")].some((u) => u.contains(menu));
    if (search) closeSearch(search);
    setTimeout(() => btn.click(), motionOff() ? 0 : inList && !search ? 90 : 190);
  }, true);
  // A tap opens the slot at once; the list follows when loaded.
  document.addEventListener("click", (e) => {
    const row = e.target.closest(".sidebar .shelf-row, .sidebar .browse-row");
    if (!row || motionOff() || e.target.closest("button")) return;
    if (pending) { pending.st.el.remove(); pending = null; }
    const slotH = slot.hidden ? 0 : slot.offsetHeight;   // an open search shuts as the row rises
    row.dataset.navRow = "";
    const st = stage(sidebarCopy(), row);
    delete row.dataset.navRow;
    st.well.style.background = surface("--surface-inner");
    const h = sidebar.clientHeight - st.r.bottom;
    const open = { duration: forHeight(h, 170, 260), easing: ease("--ease-slot"), fill: "forwards" };
    st.below.animate([{ transform: "none" }, { transform: `translateY(${h}px)` }], open);
    // An open search shuts as the row rises: everything below it moves up with it.
    if (slotH) {
      const shut = shutting(), b = st.r.bottom;
      [st.above, st.below].forEach((c) => c.querySelector(".slot")?.animate([{ height: `${slotH}px` }, { height: "0px" }], shut));
      st.above.animate([{ clipPath: `inset(0 0 calc(100% - ${b}px) 0)` }, { clipPath: `inset(0 0 calc(100% - ${b - slotH}px) 0)` }], shut);
      st.below.animate([{ clipPath: `inset(${b}px 0 0 0)` }, { clipPath: `inset(${b - slotH}px 0 0 0)` }], shut);
      [st.well, st.label].forEach((el) => el.animate([{ translate: "0 0" }, { translate: `0 ${-slotH}px` }], shut));
    }
    const label = inSidebar(rowLabel(row));
    pending = { st, label, slotH, h };
    // Nothing came of it: close the slot again.
    pending.timer = setTimeout(() => {
      if (!pending || pending.st !== st) return;
      pending = null;
      const shut = shutting({ duration: forHeight(h, 200, 380) });
      st.below.animate([{ transform: `translateY(${h}px)` }, { transform: "none" }], shut).finished.then(() => st.el.remove());
    }, 2500);
  }, true);

  function showView(name) {
    const from = currentView;
    currentView = name;
    const forward = !!LIST_TITLE[name] && (!LIST_TITLE[from] || (from === "browse" && name === "tracks"));
    const back = !forward && !!LIST_TITLE[from];
    const p = pending;
    pending = null;
    if (p) clearTimeout(p.timer);
    if (forward && p && !motionOff()) { riseInto(name, p); return; }
    if (p) p.st.el.remove();
    if (back && from !== name && !motionOff()) slideBack(from, name);
    else applyView(name);
  }
  // Going in: the list fades into the slot, and row and slot rise, the label landing
  // exactly on the title and the bar's controls gathering round it; the copies end
  // pixel-identical to the real view, so the handover is invisible.
  function riseInto(name, { st, label, slotH, h }) {
    const fromBg = surface("--surface");
    applyView(name);
    const toBg = surface("--surface"), list = $(LIST_ID[name]), title = inSidebar($(LIST_TITLE[name]));
    const dy = Math.round(centre(label) - slotH - centre(title)), dx = Math.round(title.left - label.left), L = inSidebar(list);
    const rise = { duration: 420, delay: 60, easing: SPRING || ease("--ease-detent"), fill: "forwards" };
    const inner = listCopy(list);
    st.well.appendChild(inner);
    inner.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 120, easing: "ease-out" });
    st.el.style.background = toBg;   // no gaps showing the view underneath
    const settle = { ...rise, easing: "ease-out", duration: 200 };
    st.well.animate([{ transform: "none" }, { transform: `translateY(${L.top + dy + slotH - st.r.bottom}px)` }], settle);
    st.below.animate([{ transform: `translateY(${h}px)` }, { transform: `translateY(${sidebar.clientHeight + Math.abs(dy)}px)` }], settle);   // on out of sight under the list
    const bar = barCopy(name, inSidebar($(LIST_VIEW[name]).querySelector(".list-bar")).top + dy);
    bar.style.background = fromBg;   // the row's colour: only the list goes darker
    st.belt.insertBefore(bar, st.label);
    bar.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 180, delay: 200, fill: "both", easing: "ease-out" });
    st.label.animate(looks(st, $(LIST_TITLE[name]), dx), { ...rise, fill: "both" });
    crossfade(st.label, false, { ...rise, easing: "ease-out", duration: 300 });
    st.rowBits.forEach((c) => c.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 160, delay: 60, fill: "forwards" }));
    setTimeout(tick, 290);
    st.belt.animate([{ transform: "none" }, { transform: `translateY(${-dy}px)` }], rise).finished.then(() => st.el.remove(), () => st.el.remove());
  }
  // Going back: the bar drops to its row carrying the list, then the slot closes.
  function slideBack(from, name) {
    const oldList = $(LIST_ID[from]), title = inSidebar($(LIST_TITLE[from])), L = inSidebar(oldList);
    const text = $(LIST_TITLE[from]).textContent.trim(), barTop = inSidebar($(LIST_VIEW[from]).querySelector(".list-bar")).top;
    // A drawer still shutting in the list goes along in the copy, finishing as it travels.
    const halfShut = !menu.hidden || !oldList.contains(menu) ? 0 : menu.getBoundingClientRect().height;
    const leaving = listCopy(oldList), scroll = oldList.scrollTop, fromBg = surface("--surface"), bar = barCopy(from, 0);
    const copyMenu = halfShut && leaving.querySelector(".menu");
    if (copyMenu) {
      copyMenu.removeAttribute("hidden");
      copyMenu.animate([{ height: `${halfShut}px` }, { height: "0px" }], shutting({ duration: 120 }));
    }
    applyView(name);
    const row = [...$(LIST_ID[name]).querySelectorAll(".shelf-row, .browse-row")].find((x) => rowLabel(x)?.textContent.trim() === text);
    if (!row) return;   // nothing to land on: just the swap
    row.dataset.navRow = "";
    const st = stage(sidebarCopy(), row);
    delete row.dataset.navRow;
    const label = inSidebar(rowLabel(row)), dy = Math.round(centre(label) - centre(title)), dx = Math.round(title.left - label.left), h = sidebar.clientHeight - L.top;
    Object.assign(st.well.style, { top: `${L.top + dy}px`, background: fromBg });
    st.el.style.background = surface("--surface");
    st.well.appendChild(leaving);
    leaving.scrollTop = scroll;
    bar.style.top = `${barTop + dy}px`;
    bar.style.background = surface("--surface");
    st.belt.insertBefore(bar, st.label);
    const drop = { duration: 420, easing: SPRING || ease("--ease-detent"), fill: "both" };
    const shut = shutting({ delay: 160, duration: forHeight(h, 200, 380), fill: "both" });
    bar.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 140, fill: "both", easing: "ease-in" });
    st.belt.animate([{ transform: `translateY(${-dy}px)` }, { transform: "none" }], drop);
    // The list is drawn up and fades early, so a tall slot reads as a dark band closing.
    leaving.animate([{ transform: "none", opacity: 1 }, { transform: "translateY(-16px)", opacity: 0 }], { ...shut, duration: shut.duration * 0.6 });
    st.label.animate(looks(st, $(LIST_TITLE[from]), dx).reverse(), drop);
    crossfade(st.label, true, { duration: 300, easing: "ease-out", fill: "both" });
    st.rowBits.forEach((c) => c.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, delay: 120, fill: "both" }));
    setTimeout(tick, 240);
    st.below.animate([{ transform: `translateY(${h}px)` }, { transform: "none" }], shut).finished.then(() => st.el.remove(), () => st.el.remove());
  }
  // Each list remembers its scroll position for coming back.
  const scrollMem = {};
  const scrollKey = (v) => `${v}|${LIST_TITLE[v] ? $(LIST_TITLE[v]).textContent : ""}`;
  function applyView(name) {
    const was = currentShown, oldList = was && $(LIST_ID[was]);
    if (oldList && oldList.offsetParent) scrollMem[scrollKey(was)] = oldList.scrollTop;
    currentShown = name;
    $("shelfView").hidden = name !== "shelf";
    $("browseView").hidden = name !== "browse";
    $("tracksView").hidden = name !== "tracks";
    $("podcastsView").hidden = name !== "podcasts";
    $("episodesView").hidden = name !== "episodes";
    $("shortlistView").hidden = name !== "shortlist";
    // Inside a tape, a browse list or a show, its own bar replaces the library's.
    sidebar.classList.toggle("in-list", name in LIST_VIEW);
    // Depth: each level in is a step darker.
    sidebar.dataset.depth = name === "browse" || name === "episodes" || name === "shortlist" ? 1
      : name === "tracks" ? (trackParent === "albums" || trackParent === "artists" ? 2 : 1) : 0;
    if (sidebar.classList.contains("in-list")) closeSlot();
    const back = scrollMem[scrollKey(name)], list = $(LIST_ID[name]);
    if (back != null) {
      if (back > list.scrollHeight - list.clientHeight) list.fillNow?.();   // rows still to come
      list.scrollTop = back;
    }
    syncHistory();
  }

  // ---------- album / artist browse ----------
  async function openBrowse(kind) {
    const tok = ++navToken;
    const rows = await quickGet(kind === "albums" ? "api/albums" : "api/artists", tok, (fresh) => { browseRows = fresh; applyBrowseSearch(); });
    if (tok !== navToken) return;
    setBrowse(kind);
    browseRows = rows;
    closeSearch($("browseSearch"));
    renderBrowse(browseRows);
    showView("browse");
  }
  // The browse list a song list goes back to: its kind, title and tools.
  function setBrowse(kind) {
    currentBrowse = kind;
    $("metaEnrichBtn").hidden = kind !== "albums";
    if (!metaPolling) resetMetaPanel();
    $("browseTitle").textContent = kind === "albums" ? "Albums" : "Artists";
  }
  function renderBrowse(rows) {
    const el = $("browseList");
    el.innerHTML = "";
    if (!rows.length) {
      const q = $("browseSearch").value.trim();
      el.innerHTML = `<div class="empty-note"></div>`;
      el.firstChild.textContent = q ? `Nothing matches “${q}”.`
        : currentBrowse === "albums" ? "No albums yet — they appear as you add songs with album tags."
        : "No artists yet — they appear as you add songs.";
      return;
    }
    renderInChunks(el, rows, (r) => {
      const li = document.createElement("li");
      li.tabIndex = 0;   // reachable by Tab; Enter opens or plays it
      li.className = "browse-row";
      if (currentBrowse === "albums") {
        li.innerHTML = `${coverHtml(coverOf(r, true), ICONS.disc)}<span class="browse-meta">
          <span class="browse-name"></span><span class="browse-sub"></span></span>
          <span class="shelf-count">${r.count}</span>`;
        li.querySelector(".browse-sub").textContent = [r.artist, r.year, r.genre].filter(Boolean).join(" · ");
        li.addEventListener("click", () => openAlbumTracks(r.name));
      } else {
        li.innerHTML = `<span class="shelf-ico">${ICONS.artist}</span><span class="browse-meta">
          <span class="browse-name"></span></span><span class="shelf-count">${r.count}</span>`;
        li.addEventListener("click", () => openArtistTracks(r.name));
      }
      li.querySelector(".browse-name").textContent = r.name;
      return li;
    });
  }
  function applyBrowseSearch() {
    const q = $("browseSearch").value.toLowerCase().trim();
    renderBrowse(q ? browseRows.filter((r) =>
      (r.name + " " + (r.artist || "") + " " + (r.genre || "")).toLowerCase().includes(q)) : browseRows);
  }
  async function openAlbumTracks(album) {
    const tok = ++navToken;
    const data = await quickGet(`api/albums/tracks?album=${encodeURIComponent(album)}`, tok, (fresh) => { view = fresh; applySearch(); });
    if (tok !== navToken) return;
    view = data;
    const years = data.map((t) => t.year).filter(Boolean);
    const genres = [...new Set(data.map((t) => t.genre).filter(Boolean))];
    const discs = new Set(data.map((t) => t.disc).filter(Boolean)).size;
    const parts = [];
    if (years.length) parts.push(String(Math.min(...years)));
    if (genres.length) parts.push(genres.join(", "));
    if (discs > 1) parts.push(`${discs} discs`);
    const art = data.find((t) => t.cover);
    const by = [...new Set(data.map((t) => t.artist).filter(Boolean))];
    openTrackList(album, "albums", "Albums", { name: album, by: by.length > 2 ? "Various artists" : by.join(" & "),
                                               detail: parts.join(" · "), cover: art && art.cover });
  }
  async function openArtistTracks(artist) {
    const tok = ++navToken;
    const data = await quickGet(`api/artists/tracks?artist=${encodeURIComponent(artist)}`, tok, (fresh) => { view = fresh; applySearch(); });
    if (tok !== navToken) return;
    view = data;
    openTrackList(artist, "artists", "Artists");
  }
  // An album's header: its cover, its whole name (the bar may cut it short), the artist and the details.
  function setTapeMeta(meta) {
    const el = $("tapeMeta");
    el.hidden = !meta;
    if (!meta) { el.innerHTML = ""; return; }
    el.innerHTML = `${coverHtml(meta.cover, ICONS.disc)}<span class="browse-meta"><span class="tape-meta-name"></span>`
      + `<span class="browse-sub"></span><span class="browse-sub"></span></span>`;
    coverFallback(el, ICONS.disc);
    el.querySelector(".tape-meta-name").textContent = meta.name;
    const [by, detail] = el.querySelectorAll(".browse-sub");
    by.textContent = meta.by;
    detail.textContent = meta.detail;
  }
  function openTrackList(title, parent, backLabel, meta) {
    currentTape = null;
    trackParent = parent;
    setTapeMeta(meta);
    const titleEl = $("tapeTitle");
    titleEl.textContent = title;
    titleEl.contentEditable = "false";
    const renamable = parent === "artists" || parent === "albums";
    titleEl.classList.toggle("editable", renamable);
    titleEl.onclick = !renamable ? null : parent === "artists"
      ? () => startTitleEdit((name, orig) => renameArtist(orig, name))
      : () => startTitleEdit((name, orig) => saveAlbum(orig, { name }).then((r) => r.album));
    setListBar(backLabel);
    renderTracks(view);
    showView("tracks");
  }

  // Rename an artist everywhere. If the new name matches an existing artist the
  // tracks merge, so ask first; either way the toast offers Undo.
  async function renameArtist(orig, name) {
    const p = await jget(`api/artists/rename-preview?old=${encodeURIComponent(orig)}&new=${encodeURIComponent(name)}`);
    const n = (k) => `${k} song${k === 1 ? "" : "s"}`;
    if (p.merges_into && p.name !== orig) {
      const ok = await askConfirm(`Merge into “${p.name}”?`, {
        detail: `${n(p.tracks)} by “${orig}” will join ${n(p.merges_into)} already under “${p.name}”.`,
        ok: "Merge",
      });
      if (!ok) throw new Error("cancelled");
    }
    const r = await jsend("api/artists", "PATCH", { old: orig, new: name }).then((x) => x.json());
    browseRows = await jget("api/artists");
    renderBrowse(browseRows);
    openArtistTracks(r.name);
    const note = r.tag_failures ? ` (${r.tag_failures} file tag${r.tag_failures === 1 ? "" : "s"} couldn't be updated)` : "";
    toast(`Renamed to “${r.name}”${note}`, {
      action: "Undo",
      onAction: async () => {
        try {
          await jsend("api/tracks/artist", "PATCH", { track_ids: r.track_ids, artist: orig });
          browseRows = await jget("api/artists");
          renderBrowse(browseRows);
          openArtistTracks(orig);
          toast(`Changed back to “${orig}”`);
        } catch (e) { console.error(e); toast(errText(e, "Couldn't undo the rename.")); }
      },
    });
    return r.name;
  }

  // ---------- podcasts ----------
  async function openPodcasts() {
    const tok = ++navToken;
    let data;
    try { data = await quickGet("api/podcast/shows", tok, (fresh) => { showsData = fresh; renderShows(fresh); }); }
    catch (e) { console.error(e); toast("Couldn't load podcasts."); return; }
    if (tok !== navToken) return;
    showsData = data;
    renderShows(data);
    showView("podcasts");
  }
  function renderShows(data) {
    const el = $("showList");
    el.innerHTML = "";
    if (!data.shows.length && !data.loose_count) {
      el.innerHTML = `<div class="first-run"><p class="first-run-title">No shows yet.</p>
        <p class="first-run-body">Follow one with its RSS or YouTube link.</p></div>`;
      return;
    }
    data.shows.forEach((s) => {
      const li = document.createElement("li");
      li.tabIndex = 0;   // reachable by Tab; Enter opens or plays it
      li.className = "browse-row";
      li.innerHTML = `${coverHtml(s.has_image && M.epShowCoverBase + s.id, ICONS.podcast)}<span class="browse-meta">
        <span class="browse-name"></span><span class="browse-sub"></span></span>
        <span class="shelf-count">${s.unplayed ? s.unplayed + " new" : s.count}</span>`;
      li.querySelector(".browse-name").textContent = s.title;
      li.querySelector(".browse-sub").textContent = s.source_type === "youtube" ? "YouTube" : "RSS";
      li.addEventListener("click", () => openShow(s));
      el.appendChild(li);
    });
    if (data.loose_count) {
      const li = document.createElement("li");
      li.tabIndex = 0;   // reachable by Tab; Enter opens or plays it
      li.className = "browse-row";
      li.innerHTML = `<span class="browse-cover browse-cover--blank">${ICONS.podcast}</span>
        <span class="browse-meta"><span class="browse-name">Unsorted episodes</span></span>
        <span class="shelf-count">${data.loose_count}</span>`;
      li.addEventListener("click", openLoose);
      el.appendChild(li);
    }
  }
  async function openShow(s) {
    const tok = ++navToken;
    const data = await quickGet(`api/podcast/shows/${s.id}/episodes`, tok, (fresh) => { currentShow = fresh.show; episodes = fresh.episodes; applyEpisodeSearch(); });
    if (tok !== navToken) return;
    currentShow = data.show;
    // manual tapes can't refresh; only real shows can be deleted from here
    enterEpisodes(data.show.title, data.episodes, { refreshable: data.show.refreshable, deletable: true });
  }
  async function openLoose() {
    const tok = ++navToken;
    const data = await quickGet("api/podcast/episodes/loose", tok, (fresh) => { episodes = fresh.episodes; applyEpisodeSearch(); });
    if (tok !== navToken) return;
    currentShow = null;
    enterEpisodes("Unsorted episodes", data.episodes, { refreshable: false, deletable: false });
  }
  // Shared tail for the two episode views (a show's episodes, or Unsorted episodes).
  function enterEpisodes(title, eps, { refreshable, deletable }) {
    episodes = eps;
    $("showTitle").textContent = title;
    showActions = { refreshable, deletable };
    $("showMoreBtn").hidden = !refreshable && !deletable;
    closeSearch($("epSearch"));
    renderEpisodes(episodes);
    showView("episodes");
  }
  function formatEpDate(iso) {
    if (!iso) return "";
    const d = new Date(iso);
    return isNaN(d) ? "" : d.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
  }
  function renderEpisodes(list) { renderEpisodeRows(list); keepMenu($("episodeList")); }
  function renderEpisodeRows(list) {
    const el = $("episodeList");
    el.innerHTML = "";
    if (!list.length) {
      const q = $("epSearch").value.trim();
      el.innerHTML = `<div class="empty-note"></div>`;
      el.firstChild.textContent = q ? `Nothing matches “${q}”.`
        : epFilter === "unplayed" ? "No unplayed episodes."
        : epFilter === "downloaded" ? "No downloaded episodes."
        : "No episodes yet. Use ⋯ → Check for new episodes.";
      return;
    }
    renderInChunks(el, list, (e, i) => {
      const li = document.createElement("li");
      li.tabIndex = 0;   // reachable by Tab; Enter opens or plays it
      li.dataset.id = e.id;
      li.className = e.played ? "played" : "";   // layout comes from .track-list li
      const pct = (!e.played && e.duration && e.position)
        ? Math.min(100, (e.position / e.duration) * 100) : 0;
      const sub = [
        formatEpDate(e.published_at),
        e.duration ? fmt(e.duration) : (e.status === "new" ? "Not downloaded yet" : ""),
        e.status === "downloading" ? "Downloading…" : "",
      ].filter(Boolean).join(" · ");
      li.innerHTML = `<span class="tl-meta">
          <div class="tl-title"></div><div class="tl-sub"></div>
          <div class="ep-prog"${pct ? "" : " hidden"}><div class="ep-prog-fill" style="width:${pct}%"></div></div>
        </span>
        <button class="tl-add ep-played" title="${e.played ? "Mark as unplayed" : "Mark as played"}" aria-label="${e.played ? "Mark as unplayed" : "Mark as played"}">${e.played ? ICONS.check : ICONS.circleO}</button>
        <button class="tl-add ep-menu" title="More" aria-label="More">${ICONS.more}</button>`;
      li.querySelector(".tl-title").textContent = e.title;
      li.querySelector(".tl-title").title = e.title;
      li.querySelector(".tl-sub").textContent = sub;
      li.querySelector(".ep-played").addEventListener("click", (ev) => { ev.stopPropagation(); togglePlayed(e); });
      li.querySelector(".ep-menu").addEventListener("click", (ev) => {
        ev.stopPropagation();
        if (!menu.hidden && menu.dataset.for === "ep" + e.id) closeMenu();
        else openEpisodeMenu(ev, e);
      });
      li.addEventListener("click", () => playEpisode(list, i));
      return li;
    }, markActive);
  }
  let epFilter = localStorage.getItem("tapes-ep-filter") || "all";  // all | unplayed | downloaded
  function applyEpisodeSearch() {
    const q = $("epSearch").value.toLowerCase().trim();
    let list = episodes;
    if (epFilter === "unplayed") list = list.filter((e) => !e.played);
    else if (epFilter === "downloaded") list = list.filter((e) => e.status === "ready");
    if (q) list = list.filter((e) => e.title.toLowerCase().includes(q));
    renderEpisodes(list);
  }
  function updateEpFilterBtns() {
    [...$("epFilter").children].forEach((b) => b.classList.toggle("active", b.dataset.f === epFilter));
  }
  // ---- per-episode menu (assign to show / remove download / delete) ----
  function openEpisodeMenu(e, ep) {
    if (!beginMenu("ep" + ep.id)) return;
    // Unsorted episodes can be moved into a show (an in-place picker).
    if (ep.show_id == null)
      menu.appendChild(menuItem("Move to show…", () => openAssignMenu(e, ep)));
    if (ep.status === "ready" && Offline.supported)
      menu.appendChild(Offline.keepsEpisode(ep.id)
        ? menuItem("Remove from this device", () => { Offline.forgetEpisode(ep.id); toast(`Removed “${ep.title}” from this device`); }, closeMenu)
        : menuItem("Keep on this device", () => keepOnDevice(`“${ep.title}”`, () => Offline.keepEpisode(ep)), closeMenu));
    if (ep.status === "ready")
      menu.appendChild(menuItem("Remove download", () => removeDownload(ep), closeMenu));
    // A followed show's feed would bring a deleted episode back on the next
    // refresh, so there it's hidden instead; delete is for everything else.
    if (ep.show_id != null && currentShow && currentShow.refreshable)
      menu.appendChild(menuItem("Hide episode", () => hideEpisode(ep), closeMenu));
    else
      menu.appendChild(menuItem("Delete episode", () => deleteEpisode(ep), closeMenu, { danger: true }));
    showMenuAt(e);
  }
  async function openAssignMenu(e, ep) {
    if (!showsData) { try { showsData = await jget("api/podcast/shows"); } catch (_) { /* ignore */ } }
    menu.innerHTML = "";
    (showsData?.shows || []).forEach((s) =>
      menu.appendChild(menuItem(s.title, () => assignEpisode(ep, { show_id: s.id }), closeMenu)));
    menu.appendChild(menuSep());
    menu.appendChild(menuItem("New show…", () => askInMenu("Add show", (name) => assignEpisode(ep, { new_show_name: name }))));
    showMenuAt(e);
  }
  async function assignEpisode(ep, body) {
    let res;
    try { res = await jsend(`api/podcast/episodes/${ep.id}/assign`, "POST", body).then((r) => r.json()); }
    catch (err) { console.error(err); toast(errText(err, "Couldn't move the episode.")); return; }
    episodes = episodes.filter((x) => x.id !== ep.id);   // it left Unsorted episodes
    applyEpisodeSearch();
    showsData = null;   // counts/new show changed — refetch on next open
    toast(`Moved to “${res.show.title}”`);
  }
  async function removeDownload(ep) {
    try { await jsend(`api/podcast/episodes/${ep.id}/remove-download`, "POST"); }
    catch (err) { console.error(err); toast("Couldn't remove the download."); return; }
    ep.status = "new"; ep.file_path = null;
    applyEpisodeSearch();
    toast("Download removed");
  }
  async function deleteEpisode(ep) {
    if (!await askConfirm(`Delete “${ep.title}”?`, { detail: "Its download is removed too.", ok: "Delete", danger: true })) return;
    try { await jsend(`api/podcast/episodes/${ep.id}`, "DELETE"); }
    catch (err) { console.error(err); toast("Couldn't delete."); return; }
    episodes = episodes.filter((x) => x.id !== ep.id);
    applyEpisodeSearch();
  }
  async function hideEpisode(ep) {
    try { await jsend(`api/podcast/episodes/${ep.id}/hide`, "POST"); }
    catch (err) { console.error(err); toast(errText(err, "Couldn't hide that episode.")); return; }
    const at = episodes.findIndex((x) => x.id === ep.id);
    episodes = episodes.filter((x) => x.id !== ep.id);
    showsData = null;   // counts changed
    applyEpisodeSearch();
    toast(`Hid “${ep.title}”`, {
      action: "Undo",
      onAction: async () => {
        try {
          const back = await jsend(`api/podcast/episodes/${ep.id}/unhide`, "POST").then((r) => r.json());
          episodes.splice(Math.max(0, at), 0, back);
          showsData = null;
          applyEpisodeSearch();
        } catch (err) { console.error(err); toast(errText(err, "Couldn't bring it back.")); }
      },
    });
  }
  // Start the download without the "wait for it" UI (used while streaming).
  function fetchEpisodeQuietly(t) {
    jsend(`api/podcast/episodes/${t.id}/play`, "POST").catch(() => { /* streaming still works */ });
  }
  async function playEpisode(list, i) {
    const e = list[i];
    if (e.status === "ready" || canStreamRemote(e)) { startEpisodePlayback(list, i); return; }
    let res;
    try { res = await jsend(`api/podcast/episodes/${e.id}/play`, "POST").then((r) => r.json()); }
    catch (err) { console.error(err); toast("Couldn't start the episode."); return; }
    if (res.ready) { e.status = "ready"; startEpisodePlayback(list, i); return; }
    // Downloading — reveal the progress panel and auto-play when its job finishes.
    pendingPlays[e.id] = { list, i };
    e.status = "downloading";
    applyEpisodeSearch();
    openDlStream();
    toast("Downloading episode…");
  }
  function startEpisodePlayback(list, i) {
    newTape(list);
    baseQueue = list.slice();
    queue = list.slice();
    qi = i;
    loadCurrent(true);
  }
  // Show a "downloading…" deck state and fetch an episode that was reached before
  // it was downloaded; onPodcastJobDone plays it once the job completes.
  function loadPendingEpisode(t) {
    cassette.closest(".deck").classList.add("is-episode");
    cassette.classList.add("loaded");
    labelTitle.textContent = t.title;
    labelArtist.textContent = subLine(t) + " · downloading…";
    labelArt.removeAttribute("src");
    markActive();
    updateUpNext();
    updateMini();
    pendingPlays[t.id] = { list: queue, i: qi };
    jsend(`api/podcast/episodes/${t.id}/play`, "POST").then((r) => r.json()).then((res) => {
      if (res.ready) { t.status = "ready"; loadCurrent(true); }
      else openDlStream();
    }).catch((e) => { console.error(e); toast("Couldn't load episode."); });
  }
  // A podcast download job finished (or errored — it just drops off the stream).
  // Re-sync the open view's statuses, then play if this episode was awaited.
  async function onPodcastJobDone(epId) {
    const pend = pendingPlays[epId];
    delete pendingPlays[epId];
    if (!$("episodesView").hidden) {
      try {
        const data = currentShow
          ? await jget(`api/podcast/shows/${currentShow.id}/episodes`)
          : await jget("api/podcast/episodes/loose");
        episodes = data.episodes;
        applyEpisodeSearch();
      } catch (e) { console.error(e); }
    }
    if (!pend) return;
    const e = episodes.find((x) => x.id === epId);
    if (e && e.status === "ready") startEpisodePlayback(episodes, episodes.indexOf(e));
    else toast("Episode download failed.");
  }
  async function togglePlayed(e) {
    const played = !e.played;
    try { await jsend(`api/podcast/episodes/${e.id}/played`, "POST", { played }); }
    catch (err) { console.error(err); toast("Couldn't update."); return; }
    e.played = played;
    if (played) e.position = 0;
    applyEpisodeSearch();
  }
  function markEpisodePlayed(t) {
    t.played = true; t.position = 0;
    jsend(`api/podcast/episodes/${t.id}/progress`, "PUT", { position: 0, played: true }).catch(() => {});
    const e = episodes.find((x) => x.id === t.id);
    if (e) { e.played = true; e.position = 0; }
    if (!$("episodesView").hidden) applyEpisodeSearch();
  }
  async function refreshCurrentShow() {
    if (!currentShow) return;
    toast("Checking for new episodes…");
    try {
      const r = await jsend(`api/podcast/shows/${currentShow.id}/refresh`, "POST").then((x) => x.json());
      toast(r.added ? `${r.added} new episode${r.added > 1 ? "s" : ""}` : "No new episodes");
      if (r.added) await openShow(currentShow);
    } catch (e) { console.error(e); toast(errText(e, "Couldn't check for new episodes.")); }
  }
  async function deleteCurrentShow() {
    if (!currentShow) return;
    const followed = currentShow.refreshable;
    if (!await askConfirm(followed ? `Unfollow “${currentShow.title}”?` : `Delete the show “${currentShow.title}”?`, {
      detail: "Its episodes and any downloads are removed from Tapes.",
      ok: followed ? "Unfollow" : "Delete", danger: true })) return;
    try { await jsend(`api/podcast/shows/${currentShow.id}`, "DELETE"); }
    catch (e) { console.error(e); toast(errText(e, "Couldn't delete the show.")); return; }
    toast(`${followed ? "Unfollowed" : "Deleted"} “${currentShow.title}”`);
    currentShow = null;
    openPodcasts();
  }

  // Inline-edit the track-list header. `save(name, orig)` does the persistence and
  // resolves to the final name to display (which may differ from what was typed —
  // an artist rename can merge onto an existing spelling). On reject we revert.
  function startTitleEdit(save) {
    const el = $("tapeTitle");
    if (el.contentEditable === "true") return;
    const orig = el.textContent;
    el.contentEditable = "true";
    el.focus();
    // Select all of the title (execCommand is deprecated).
    const range = document.createRange();
    range.selectNodeContents(el);
    const sel = window.getSelection();
    sel.removeAllRanges();
    sel.addRange(range);

    function commit(doSave) {
      el.onblur = null;
      el.onkeydown = null;
      const name = doSave ? el.innerText.trim() : orig;
      el.contentEditable = "false";
      el.textContent = name || orig;
      if (doSave && name && name !== orig) {
        Promise.resolve(save(name, orig))
          .then((finalName) => { el.textContent = finalName || name; })
          .catch(() => { el.textContent = orig; });
      }
    }

    // Only Enter saves; tapping/clicking away cancels, so a stray tap can't rename.
    el.onblur = () => commit(false);
    el.onkeydown = (e) => {
      if (e.key === "Enter") { e.preventDefault(); commit(true); }
      if (e.key === "Escape") commit(false);
    };
  }

  function renderTracks(list) { renderTrackRows(list); markOffline(); keepMenu($("trackList")); }
  // Each song row: kept on this device (and whether it's down yet), and offline, out of reach.
  function markOffline() {
    const online = navigator.onLine;
    [...$("trackList").children].forEach((li) => {
      const id = Number(li.dataset.id);
      if (!id) return;
      li.classList.toggle("kept", Offline.keepsSong(id));
      li.classList.toggle("on-device", Offline.has(id));
      li.classList.toggle("away", !online && !Offline.has(id));
    });
  }
  function renderTrackRows(list) {
    const el = $("trackList");
    el.innerHTML = "";
    if (!list.length) {
      const q = $("search").value.trim();
      el.innerHTML = `<div class="empty-note"></div>`;
      el.firstChild.textContent = q ? `Nothing matches “${q}”.`
        : currentTape && currentTape.kind === "user" ? "This tape is empty. Tap + on any song to add it here."
        : currentTape && currentTape.key === "device" ? "Nothing's on this device yet. A tape's ⋯ or a song's ⋯ can keep it here."
        : "No songs yet. Tap + Add to rip one from a link.";
      return;
    }
    // Drag-reorder only makes sense (and persists) for a user tape, and only
    // when the list isn't filtered by a search.
    const reorderable = !!(currentTape && currentTape.kind === "user") && !$("search").value.trim();
    // The second line shows only what the header doesn't: nothing in an album
    // (bar a compilation's other artists), the album in an artist, else the artist.
    const inAlbum = !currentTape && trackParent === "albums", inArtist = !currentTape && trackParent === "artists";
    const counts = {};
    if (inAlbum) view.forEach((t) => { if (t.artist) counts[t.artist] = (counts[t.artist] || 0) + 1; });
    const albumArtist = Object.keys(counts).sort((x, y) => counts[y] - counts[x])[0];
    const makeRow = (t, i) => {
      const li = document.createElement("li");
      li.tabIndex = 0;   // reachable by Tab; Enter opens or plays it
      li.dataset.id = t.id;
      const handle = reorderable ? `<span class="tl-drag drag-handle" title="Drag to reorder" aria-hidden="true">${ICONS.grip}</span>` : "";
      li.innerHTML = `${handle}<span class="tl-num">${i + 1}</span>
        <span class="tl-meta"><div class="tl-title"></div><div class="tl-sub"></div></span>
        <span class="tl-kept ico" title="On this device" aria-label="On this device">${ICONS.device}</span>
        <span class="tl-dur">${t.duration ? fmt(t.duration) : ""}</span>
        <button class="tl-add tl-addto" title="Add to…" aria-label="Add to tape or queue">${ICONS.plus}</button>
        <button class="tl-add tl-more" title="More" aria-label="More">${ICONS.more}</button>`;
      li.querySelector(".tl-title").textContent = t.title;
      li.querySelector(".tl-title").title = t.title;   // full text on hover
      const sub = li.querySelector(".tl-sub");
      if (inArtist) sub.textContent = [t.album, t.year].filter(Boolean).join(" · ");
      else if (t.artist) sub.textContent = inAlbum && t.artist === albumArtist ? "" : t.artist;
      else if (!inAlbum || albumArtist) {
        const u = document.createElement("span");
        u.className = "unknown"; u.textContent = "Unknown artist";
        sub.append(u);
      }
      if (!sub.textContent) sub.remove();
      li.querySelector(".tl-addto").addEventListener("click", (e) => { e.stopPropagation(); openAddMenu(e, t); });
      li.querySelector(".tl-more").addEventListener("click", (e) => {
        e.stopPropagation();
        if (!menu.hidden && menu.dataset.for === String(t.id)) closeMenu();
        else openMenu(e, t);
      });
      const h = li.querySelector(".tl-drag");
      if (h) h.addEventListener("click", (e) => e.stopPropagation());
      li.addEventListener("click", () => playFromList(list, i));
      return li;
    };
    if (reorderable) { list.forEach((t, i) => el.appendChild(makeRow(t, i))); markActive(); }
    else renderInChunks(el, list, makeRow, markActive);
  }

  function applySearch() {
    const q = $("search").value.toLowerCase().trim();
    renderTracks(q ? view.filter((t) =>
      (t.title + " " + t.artist + " " + t.album).toLowerCase().includes(q)) : view);
  }

  // ---------- phone layout: library first, the tape held on its side ----------
  const phoneQuery = window.matchMedia("(max-width: 640px)");
  const isMobile = () => phoneQuery.matches;
  // On a phone the deck is the tape, held on its side: its left to right runs
  // down the screen, and its down is the screen's left.
  const holding = () => isMobile() && app.classList.contains("deck-open");
  const along = (r, e) => holding() ? (e.clientY - r.top) / r.height : (e.clientX - r.left) / r.width;
  const heldDelta = (dx, dy) => holding() ? [dy, -dx] : [dx, dy];
  const openDeck = () => { app.classList.add("deck-open"); DeckFX.hold(true); };
  const closeDeck = () => {
    if (app.classList.contains("deck-open")) DeckFX.hold(false);
    app.classList.remove("deck-open");
  };

  // The phone mini-player mirrors the deck: art, title, play/pause.
  function updateMini() {
    const t = currentTrack();
    $("mini").hidden = !t;
    if (!t) { closeDeck(); return; }
    $("miniTitle").textContent = t.title;
    $("miniSub").textContent = subLine(t);
    const art = artUrl(t) || "";
    if ($("miniArt").dataset.src !== art) {
      $("miniArt").dataset.src = art;
      $("miniArt").innerHTML = coverHtml(art, t.kind === "episode" ? ICONS.podcast : ICONS.note);
      coverFallback($("miniArt"), ICONS.note);
    }
    paintPlay();
  }
  // Both play keys show one fact: held down, with a pause on them, while it plays.
  function paintPlay() {
    const playing = !audio.paused;
    for (const b of [playBtn, $("miniPlay")]) {
      b.innerHTML = playing ? ICONS.pause : ICONS.play;
      b.classList.toggle("down", playing);
    }
    $("miniPlay").setAttribute("aria-label", playing ? "Pause" : "Play");
  }

  // ---------- playback ----------
  function shuffleArray(a) {
    for (let i = a.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [a[i], a[j]] = [a[j], a[i]];
    }
    return a;
  }
  // Starting a different list puts a new tape in: the old one ejects and the
  // new one starts on side A (Keep playing turns it over to side B).
  const listKey = (list) => `${list.length}:${list[0]?.id}:${list[list.length - 1]?.id}`;
  // A tape of yours prints one label design for all its songs; anything else
  // prints each album's own (label-print.js).
  let tapeChanging = false, side = "A", tapeSeed = null;
  // A radio started from an artist or album keeps to it: each top-up seeds from a few of its songs.
  let station = null;
  function startRadio() {
    if (!view.length) return;
    playFromList([view[Math.floor(Math.random() * view.length)]], 0, view.map((t) => t.id));
  }
  function newTape(list, radioSeeds = null) {
    station = radioSeeds;
    tapeChanging = cassette.classList.contains("loaded") && listKey(list) !== listKey(baseQueue);
    side = "A";
    tapeSeed = currentTape && currentTape.kind === "user" ? `tape:${currentTape.key}` : null;
  }
  const labelSeed = (t) => tapeSeed || (t.kind === "episode" ? `show:${t.show}` : t.album || `${t.artist}|${t.title}`);
  function playFromList(list, i, radioSeeds = null) {
    // Offline, a tap that can't play anything changes nothing (what's playing plays on).
    if (!navigator.onLine && !(shuffleOn ? list : list.slice(i)).some(playableNow)) {
      toast("That isn't on this device, and nothing after it is.");
      return;
    }
    newTape(list, radioSeeds);
    baseQueue = list.slice();
    if (shuffleOn) {
      const chosen = baseQueue[i];
      queue = [chosen, ...shuffleArray(baseQueue.filter((_, idx) => idx !== i))];
      qi = 0;
    } else {
      queue = baseQueue.slice();
      qi = i;
    }
    loadCurrent(true);
  }
  function loadCurrent(autoplay) {
    if (queue[qi] && !playableNow(queue[qi])) {
      // Offline: on to the next song that's on this device (newer, for episodes).
      const step = activeIsEpisode() ? -1 : 1;
      let j = qi;
      do { j += step; } while (queue[j] && !playableNow(queue[j]));
      if (!queue[j]) { audio.pause(); toast("Nothing more on this device to play offline."); return; }
      qi = j;
    }
    const t = queue[qi];
    if (!t) return;
    const isEp = t.kind === "episode";
    // Reached an episode that isn't downloaded yet (e.g. auto-advance / queue jump):
    // kick off the fetch and let onPodcastJobDone resume playback when it's ready.
    if (isEp && t.status !== "ready" && !canStreamRemote(t)) { loadPendingEpisode(t); return; }
    if (isEp && t.status !== "ready") fetchEpisodeQuietly(t);   // stream now, keep a copy
    audio.open(t, srcUrl(t), { album: inAlbumRun(qi) });
    $("cassette").closest(".deck").classList.toggle("is-episode", isEp);
    audio.playbackRate = isEp ? episodeSpeed : 1;
    // Resume an episode where you left off (music resume rides the playstate path).
    if (isEp) resumeEpisodeTo(t.position);
    if (autoplay) audio.play().catch(() => {});
    if (tapeChanging) { tapeChanging = false; DeckFX.changeTape(() => paintLabel(t)); } else paintLabel(t);
    if (t.radio && side === "A") { side = "B"; DeckFX.flip(side); }
    markActive();
    // Persist the deck snapshot. For episodes, only the session (queue+cursor) —
    // the position rides on the episode and mustn't be saved as 0 before the seek.
    if (isEp) savePodcastSession(); else savePlaystate();
    prefetchNext();
    updateUpNext();
    updateMini();
    keepPlayingIfEnding();
  }
  // The label, the page title and the lock screen for what's in the deck.
  function paintLabel(t) {
    cassette.classList.add("loaded");
    $("sideLetter").textContent = side;
    labelTitle.textContent = t.title;
    labelArtist.textContent = subLine(t);
    fitLabel();
    const art = artUrl(t);
    if (art) labelArt.src = art; else labelArt.removeAttribute("src");
    document.title = `${t.title} · ${subLine(t)}`;
    setMediaSession(t);
    const seed = labelSeed(t);
    DeckFX.setLabel(seed, art).then((glow) => {
      if (t.kind === "episode" || currentTrack() !== t) return;
      DeckFX.lockArt(M.cassetteBase, t, { title: t.title, sub: subLine(t), artUrl: art, glow, seed },
        (url) => { if (currentTrack() === t) setMediaSession(t, url); });
    });
  }
  // ---------- reels ----------
  // The tape winds from the left pack to the right one as the song plays.
  // Each pack's radius follows the amount of tape on it (area, not length,
  // so it changes faster near the empty hub), and the hubs turn at the
  // speed constant tape speed implies: a small pack spins faster.
  const reels = (() => {
    // View-box geometry: hub centres, empty core and full pack radii. On a
    // real C-cassette the full pack is a little over twice the core.
    const CORE = 36, FULL = 80, CX = { L: 95.75, R: 234.25 }, CY = 92.25;
    const TAPE_SPEED = 55;   // view-box units per second at the tape surface
    const el = (id) => document.getElementById(id);
    const packL = el("packL"), packR = el("packR"), reelL = el("reelL"), reelR = el("reelR");
    // A few winding layers just inside each pack's edge, each a slightly
    // different shade, like the edge of a real pack of tape.
    const LAYERS = [[1.6, 0.18, "#7a6a5c"], [3.1, 0.12, "#000"], [4.4, 0.14, "#6b5b4e"],
                    [6.5, 0.1, "#000"], [8.8, 0.12, "#5e5045"], [12, 0.08, "#000"]];
    const makeLayers = (g, cx) => LAYERS.map(([, w, color]) => {
      const c = document.createElementNS("http://www.w3.org/2000/svg", "circle");
      c.setAttribute("cx", cx); c.setAttribute("cy", CY);
      c.setAttribute("fill", "none"); c.setAttribute("stroke", color);
      c.setAttribute("stroke-width", 0.5); c.setAttribute("stroke-opacity", w * 3);
      g.appendChild(c);
      return c;
    });
    const ringsL = makeLayers(el("layersL"), CX.L), ringsR = makeLayers(el("layersR"), CX.R);
    const placeLayers = (rings, r) => rings.forEach((c, i) => {
      const rr = r - LAYERS[i][0];
      c.setAttribute("r", Math.max(0, rr));
      c.setAttribute("visibility", rr > CORE ? "visible" : "hidden");
    });
    // A skip or seek spins the reels fast for a moment, like fast-forward or
    // rewind, even while paused; `playing` is whether the tape itself runs.
    const WHIR_MS = 450, WHIR_SPEED = 14;
    let angL = 0, angR = 0, last = 0, raf = 0, playing = false, whirDir = 0, whirEnd = 0;
    const radius = (share) => Math.sqrt(CORE * CORE + share * (FULL * FULL - CORE * CORE));
    function setPacks() {
      const p = audio.duration ? Math.min(1, Math.max(0, audio.currentTime / audio.duration)) : 0;
      const rL = radius(1 - p), rR = radius(p);
      packL.setAttribute("r", rL);
      packR.setAttribute("r", rR);
      placeLayers(ringsL, rL);
      placeLayers(ringsR, rR);
      return [rL, rR];
    }
    function frame(t) {
      const dt = last ? Math.min(0.1, (t - last) / 1000) : 0;
      last = t;
      const [rL, rR] = setPacks();
      const whir = Math.max(0, (whirEnd - t) / WHIR_MS);   // 1 → 0 as the whir dies away
      if (!reducedMotion()) {
        const rate = (playing ? audio.playbackRate || 1 : 0) + whirDir * WHIR_SPEED * whir * whir;
        const speed = TAPE_SPEED * rate * dt;
        angL = (angL + (speed / rL) * 180 / Math.PI) % 360;
        angR = (angR + (speed / rR) * 180 / Math.PI) % 360;
        reelL.setAttribute("transform", `rotate(${angL} ${CX.L} ${CY})`);
        reelR.setAttribute("transform", `rotate(${angR} ${CX.R} ${CY})`);
      }
      raf = playing || whir > 0 ? requestAnimationFrame(frame) : 0;
    }
    const run = () => { if (!raf) { last = 0; raf = requestAnimationFrame(frame); } };
    return {
      start() { playing = true; run(); },
      stop() { playing = false; setPacks(); },
      /** dir: 1 forward (next, seek ahead), -1 back. */
      whir(dir) { if (reducedMotion() || !dir) return; whirDir = Math.sign(dir); whirEnd = performance.now() + WHIR_MS; run(); },
      sync: setPacks,
    };
  })();
  ["loadedmetadata", "seeked", "emptied"].forEach((ev) => audio.addEventListener(ev, reels.sync));
  reels.sync();

  // Long titles on the paper label drift slowly sideways (and back) so the
  // whole name can be read; the full text is also the tooltip.
  function fitLabel() {
    [labelTitle, labelArtist].forEach((el) => {
      el.title = el.textContent;
      el.classList.remove("drift");
      el.style.removeProperty("--drift");
      const inner = el.scrollWidth - el.clientWidth;
      if (inner > 4) { el.style.setProperty("--drift", `-${inner}px`); el.classList.add("drift"); }
    });
  }
  window.addEventListener("resize", () => { if (currentTrack()) fitLabel(); });

  // The song after this one streams in behind it, for a gapless join (and an
  // instant skip). Repeat-one replays instead, so nothing follows.
  function upcomingIndex() {
    if (activeIsEpisode() || repeatMode === "one") return -1;
    if (qi + 1 < queue.length) return qi + 1;
    return repeatMode === "all" && queue.length > 1 ? 0 : -1;
  }
  function prefetchNext() {
    const i = upcomingIndex(), next = i >= 0 ? queue[i] : null;
    audio.setNext(next, next ? srcUrl(next) : null, { album: next ? inAlbumRun(i) : false });
    if (i >= 0) Offline.ahead(queue.slice(i).concat(repeatMode === "all" ? queue.slice(0, i) : []));
  }
  // An album playing in order gets album gain (its quiet and loud songs keep
  // their balance): true when a neighbour in the queue is from the same album.
  function inAlbumRun(i) {
    const t = queue[i];
    if (!t || !t.album) return false;
    return [queue[i - 1], queue[i + 1]].some((n) => n && n.album === t.album);
  }
  const currentTrack = () => queue[qi] || null;
  // The active deck queue is kind-pure: when an episode is playing, music's
  // shuffle/repeat don't apply and music "add to queue" starts a fresh music
  // queue rather than mixing songs into the podcast queue.
  const activeIsEpisode = () => { const c = currentTrack(); return !!c && c.kind === "episode"; };
  function markActive() {
    const cur = currentTrack();
    const isEp = !!cur && cur.kind === "episode";
    [...$("trackList").children].forEach((li) =>
      li.classList?.toggle("active", !isEp && !!cur && Number(li.dataset.id) === cur.id));
    [...$("episodeList").children].forEach((li) =>
      li.classList?.toggle("active", isEp && !!cur && Number(li.dataset.id) === cur.id));
  }
  function togglePlay() {
    if (qi < 0) { if (view.length) playFromList(view, 0); return; }
    audio.paused ? audio.play() : audio.pause();
  }
  // `lockArt`: the cassette drawn with this label (deck-fx.js), once it's stored;
  // until then the cover.
  function setMediaSession(t, lockArt) {
    if (!("mediaSession" in navigator)) return;
    const isEp = t.kind === "episode";
    const art = artUrl(t);
    navigator.mediaSession.metadata = new MediaMetadata({
      title: t.title,
      artist: isEp ? (t.show || "Podcast") : (t.artist || ""),
      album: isEp ? "" : (t.album || ""),
      artwork: lockArt ? [{ src: lockArt, sizes: "512x512", type: "image/jpeg" }]
        : art ? [{ src: art, sizes: "500x500", type: "image/jpeg" }] : [],
    });
    const handle = (action, fn) => { try { navigator.mediaSession.setActionHandler(action, fn); } catch (_) { /* unsupported */ } };
    handle("previoustrack", () => prev());
    handle("nexttrack", () => next(true));
    // Lock-screen scrubbing and skips (±15/30 s for episodes, ±10 s for songs).
    handle("seekto", (d) => { if (d.seekTime != null) seekTo(d.seekTime); });
    handle("seekbackward", (d) => skipBy(-(d.seekOffset || (isEp ? 15 : 10))));
    handle("seekforward", (d) => skipBy(d.seekOffset || (isEp ? 30 : 10)));
  }
  function go(i, autoplay) { qi = i; loadCurrent(autoplay); }
  // `manual` = user pressed next (vs. a track ending). Repeat-one only loops on
  // natural end, so pressing next still advances.
  function next(manual) {
    if (manual) reels.whir(1);
    const ep = activeIsEpisode();
    // Episodes are listed newest-first, so "forward" means newer (toward index 0)
    // — finishing one plays the next-newer episode and stops at the newest.
    if (ep) { if (qi - 1 >= 0) go(qi - 1, true); return; }
    if (!manual && repeatMode === "one") { audio.currentTime = 0; audio.play().catch(() => {}); return; }
    if (qi + 1 < queue.length) go(qi + 1, true);
    else if (repeatMode === "all") go(0, true);
    // else: end of queue — stop.
  }
  function prev() {
    reels.whir(-1);
    if (qi >= 0 && audio.currentTime > 3) { audio.currentTime = 0; return; }  // restart current first
    if (activeIsEpisode()) { if (qi + 1 < queue.length) go(qi + 1, true); return; }  // back = older
    if (qi > 0) go(qi - 1, true);
    else if (repeatMode === "all") go(queue.length - 1, true);
  }

  // ---------- podcast controls: skip and speed ----------
  const SPEEDS = [1, 1.25, 1.5, 1.75, 2];
  let episodeSpeed = Number(localStorage.getItem("tapes-ep-speed")) || 1;
  function renderSpeed() {
    const label = `${episodeSpeed}×`;
    $("speedBtn").textContent = label;
    $("speedBtn").setAttribute("aria-label", `Playback speed ${label}`);
  }
  function cycleSpeed() {
    episodeSpeed = SPEEDS[(SPEEDS.indexOf(episodeSpeed) + 1) % SPEEDS.length];
    localStorage.setItem("tapes-ep-speed", String(episodeSpeed));
    if (activeIsEpisode()) audio.playbackRate = episodeSpeed;
    renderSpeed();
  }
  function skipBy(sec) {
    if (audio.duration) seekTo(Math.min(audio.duration - 0.5, audio.currentTime + sec));
  }
  // Every seek (scrub, skip, lock screen) winds the reels the way it went.
  function seekTo(at) {
    const to = Math.max(0, at);
    reels.whir(to - audio.currentTime);
    audio.currentTime = to;
    savePlaystate();
  }

  // ---------- Keep playing ----------
  // When the queue is about to run out, related songs follow (radio.rs), so
  // the music doesn't stop; the tape turns over to side B as they start.
  let extending = false;
  async function keepPlayingIfEnding() {
    if (extending || activeIsEpisode() || repeatMode !== "off" || qi < queue.length - 2) return;
    extending = true;
    const q = queue;
    try {
      const more = await jsend("api/keep-playing", "POST", {
        seed: station ? shuffleArray(station.slice()).slice(0, 5) : queue.slice(Math.max(0, qi - 4), qi + 1).map((t) => t.id),
        exclude: queue.map((t) => t.id),
      }).then((r) => r.json());
      if (queue !== q) return;   // a new tape went in meanwhile
      const items = more.map((t) => ({ ...t, radio: true }));
      queue.push(...items);
      baseQueue.push(...items);
      prefetchNext();
      savePlaystate();
      updateUpNext();
    } catch (e) { console.warn("Keep playing:", e); }
    finally { extending = false; }
  }
  // ---------- shuffle / repeat ----------
  function setShuffle(on) {
    shuffleOn = on;
    localStorage.setItem("tapes-shuffle", on ? "1" : "0");
    const cur = currentTrack();
    if (!cur) return;
    if (on) {
      queue = [cur, ...shuffleArray(baseQueue.filter((t) => t.id !== cur.id))];
      qi = 0;
    } else {
      queue = baseQueue.slice();
      qi = Math.max(0, queue.findIndex((t) => t.id === cur.id));
    }
    prefetchNext();
    savePlaystate();
    updateUpNext();
  }
  // One toggle for the play order: in order, shuffled, the list again and again, or one song again.
  const ORDERS = { off: ["In order", "shuffle"], shuffle: ["Shuffle", "shuffle"], all: ["Repeat all", "repeat"],
                   one: ["Repeat one", "repeatOne"] };
  const playOrder = () => (shuffleOn ? "shuffle" : repeatMode);
  function setOrder(mode) {
    if (mode === "shuffle" || shuffleOn) setShuffle(mode === "shuffle");
    repeatMode = mode === "all" || mode === "one" ? mode : "off";
    localStorage.setItem("tapes-repeat", repeatMode);
    updateOrderBtn();
    prefetchNext();   // what follows depends on the order
    keepPlayingIfEnding();
  }
  function updateOrderBtn() {
    const mode = playOrder(), [label, icon] = ORDERS[mode], b = $("orderBtn");
    b.classList.toggle("active", mode !== "off");
    b.setAttribute("aria-pressed", String(mode !== "off"));
    b.innerHTML = ICONS[icon];
    b.title = label;
    b.setAttribute("aria-label", label);
  }

  // ---------- queue editing ----------
  // A queued song plays next: after the current one and anything queued before
  // it, not at the end of the album or list that's playing.
  function insertQueued(list, from, item) {
    let at = from + 1;
    while (at < list.length && list[at].queued) at++;
    list.splice(at, 0, item);
  }
  function addToQueue(t) {
    if (qi < 0 || activeIsEpisode()) { playFromList([t], 0); toast(`Playing “${t.title}”`); return; }
    toast(`Queued “${t.title}”`);
    const item = { ...t, queued: true };
    insertQueued(queue, qi, item);
    // Shuffled, the unshuffled order keeps it too, for when shuffle goes off.
    if (shuffleOn) insertQueued(baseQueue, baseQueue.findIndex((x) => x.id === currentTrack().id), item);
    else baseQueue = queue.slice();
    prefetchNext();
    savePlaystate();
    updateUpNext();
  }

  // ---------- Up Next (bottom bar) ----------
  // Only present when something is queued; collapsed it's a slim bar previewing
  // the next track, expanding upward into the full queue.
  const upnext = $("upnext");
  function updateUpNext() {
    if (qi < 0 || !queue.length) {
      upnext.hidden = true;
      setUpNext(false);
      return;
    }
    upnext.hidden = false;
    const remaining = queue.length - qi - 1;
    $("upnextCount").textContent = remaining > 0 ? String(remaining) : "";
    if (upnext.classList.contains("expanded")) renderQueue();
  }
  const toggleUpNext = () => setUpNext(!upnext.classList.contains("expanded"));
  function setUpNext(open) {
    upnext.classList.toggle("expanded", open);
    if (open) renderQueue();
  }
  // Tapping outside the open queue closes it (it's a sheet on phones).
  document.addEventListener("click", (e) => {
    if (upnext.classList.contains("expanded") && !upnext.contains(e.target)) setUpNext(false);
  });
  function renderQueue() {
    const el = $("queueList");
    el.innerHTML = "";
    if (!queue.length) { el.innerHTML = `<div class="queue-empty">Nothing up next. Use + → Queue on any song.</div>`; return; }
    queue.forEach((t, i) => {
      const li = document.createElement("li");
      li.dataset.id = t.id;
      li.className = "q-row" + (i === qi ? " active" : "")
        + (t.radio && !queue[i - 1]?.radio ? " side-b" : "");   // where Keep playing takes over
      li.innerHTML = `<span class="q-drag drag-handle" title="Drag to reorder" aria-hidden="true">${ICONS.grip}</span>
        <span class="q-meta"><div class="q-title"></div><div class="q-sub"></div></span>
        <button class="q-btn q-rm" title="Remove from queue" aria-label="Remove from queue">${ICONS.x}</button>`;
      li.querySelector(".q-title").textContent = t.title;
      li.querySelector(".q-title").title = t.title;
      li.querySelector(".q-sub").textContent = subLine(t);
      li.querySelector(".q-meta").addEventListener("click", () => queueJump(i));
      li.querySelector(".q-drag").addEventListener("click", (e) => e.stopPropagation());
      li.querySelector(".q-rm").addEventListener("click", (e) => { e.stopPropagation(); queueRemove(i); });
      el.appendChild(li);
    });
  }
  function queueJump(i) { qi = i; loadCurrent(true); }
  function queueRemove(i) {
    const wasCurrent = i === qi;
    const cur = queue[qi];
    const [gone] = queue.splice(i, 1);
    // Shuffled, the unshuffled order loses it too, and stays the album's order.
    baseQueue = baseQueue.filter((t) => t !== gone);
    if (!queue.length) {
      qi = -1; audio.pause(); audio.removeAttribute("src");
      updateUpNext(); markActive(); updateMini(); savePlaystate(); return;
    }
    if (wasCurrent) {
      qi = Math.min(i, queue.length - 1);
      loadCurrent(!audio.paused);     // updateUpNext() runs inside loadCurrent
    } else {
      qi = queue.indexOf(cur);
      updateUpNext(); markActive(); prefetchNext(); savePlaystate();
    }
  }

  // ---------- drag-to-reorder (mouse + touch) ----------
  function enableReorder(el, onDrop) {
    let dragLi = null, moved = false, offset = 0;
    el.addEventListener("pointerdown", (e) => {
      const handle = e.target.closest(".drag-handle");
      if (!handle) return;
      dragLi = handle.closest("li");
      if (!dragLi) return;
      moved = false;
      offset = 0;
      e.preventDefault();
      try { dragLi.setPointerCapture(e.pointerId); } catch (_) { /* ignore */ }
      dragLi.classList.add("dragging");   // lift immediately so the grab registers
    });
    el.addEventListener("pointermove", (e) => {
      if (!dragLi) return;
      moved = true;
      // Reorder: drop the row before whichever sibling the pointer is over.
      const sibs = [...el.querySelectorAll("li:not(.dragging)")];
      const after = sibs.find((r) => {
        const rc = r.getBoundingClientRect();
        return e.clientY < rc.top + rc.height / 2;
      });
      if (after) el.insertBefore(dragLi, after);
      else el.appendChild(dragLi);
      // Keep the lifted row centred under the pointer even though reflow moved
      // its slot — recompute the translate from its post-reflow layout position.
      const rect = dragLi.getBoundingClientRect();
      const layoutCenter = rect.top + rect.height / 2 - offset;
      offset = e.clientY - layoutCenter;
      dragLi.style.transform = `translateY(${offset}px)`;
    });
    function end() {
      if (!dragLi) return;
      dragLi.classList.remove("dragging");
      dragLi.style.transform = "";
      dragLi = null;
      offset = 0;
      if (moved) onDrop([...el.querySelectorAll("li")].map((li) => Number(li.dataset.id)));
    }
    el.addEventListener("pointerup", end);
    el.addEventListener("pointercancel", end);
  }
  function onTrackReorder(ids) {
    view = ids.map((id) => view.find((t) => t.id === id)).filter(Boolean);
    renderTracks(view);
    if (currentTape && currentTape.kind === "user")
      jsend(`api/playlists/${currentTape.key}/order`, "PUT", { track_ids: ids });
  }
  function onQueueReorder(ids) {
    const cur = queue[qi];
    queue = ids.map((id) => queue.find((t) => t.id === id)).filter(Boolean);
    qi = queue.indexOf(cur);
    baseQueue = queue.slice();
    updateUpNext(); markActive(); prefetchNext(); savePlaystate();
  }

  // ---------- track edit / delete ----------
  let editing = null;
  // The form opens in place of the song's menu, or under its download row.
  function openEdit(t, row) {
    if (row && !beginMenu("edit" + t.id)) { editing = null; return; }
    if (!row) clearMenu();
    fillEdit(t);
    menu.appendChild($("editCard"));
    if (row) openMenuUnder(row);
    setTimeout(() => $("edTitle").focus({ preventScroll: true }), row ? 230 : 0);
  }
  function fillEdit(t) {
    editing = t;
    $("edTitle").value = t.title || "";
    $("edArtist").value = t.artist || "";
    $("edAlbum").value = t.album || "";
    $("edTrackNo").value = t.track_no == null ? "" : t.track_no;
    $("edYear").value = t.year == null ? "" : t.year;
    $("edGenre").value = t.genre || "";
  }
  function closeEdit() { editing = null; closeMenu(); }
  // Tapping outside or Escape with unsaved changes asks first; Cancel doesn't.
  async function dismissEdit() {
    if (editing && Object.keys(editChanges()).length
        && !(await askConfirm("Discard your changes?", { ok: "Discard", danger: true }))) {
      $("edTitle").focus();   // keep editing
      return;
    }
    closeEdit();
  }
  // Only what changed, so a field the form couldn't show (or the user didn't
  // touch) is never overwritten with a blank.
  function editChanges() {
    const before = {
      title: editing.title || "", artist: editing.artist || "",
      album: editing.album || "", track_no: editing.track_no == null ? "" : String(editing.track_no),
      year: editing.year == null ? "" : String(editing.year), genre: editing.genre || "",
    };
    const after = {
      title: $("edTitle").value, artist: $("edArtist").value,
      album: $("edAlbum").value, track_no: $("edTrackNo").value,
      year: $("edYear").value, genre: $("edGenre").value,
    };
    return Object.fromEntries(Object.entries(after).filter(([k, v]) => v.trim() !== before[k].trim()));
  }
  async function saveEdit() {
    if (!editing) return;
    const id = editing.id;
    const changes = editChanges();
    if (!Object.keys(changes).length) { closeEdit(); return; }
    let updated;
    try {
      updated = await jsend(`api/tracks/${id}`, "PATCH", changes).then((r) => r.json());
    } catch (e) { console.error(e); toast(errText(e, "Couldn't save changes.")); return; }
    // Patch every in-memory copy of this track (view, queue, source order).
    [...view, ...queue, ...baseQueue].forEach((x) => {
      if (x && x.id === id) {
        x.title = updated.title; x.artist = updated.artist;
        x.album = updated.album; x.track_no = updated.track_no;
      }
    });
    closeEdit();
    applySearch();
    const cur = currentTrack();
    if (cur && cur.id === id) { paintLabel(cur); updateMini(); }   // the label, without reloading audio
    loadShelf();   // album/artist counts may have shifted
  }
  // Delete goes to the trash; the toast's Undo brings it back (file, tapes and
  // play history included).
  async function deleteTrack(t) {
    try { await jsend(`api/tracks/${t.id}`, "DELETE"); }
    catch (e) { console.error(e); toast(errText(e, "Couldn't delete that song.")); return; }
    const idx = queue.findIndex((x) => x.id === t.id);
    if (idx >= 0) queueRemove(idx);   // handles current-track/qi/Up Next cleanup
    view = view.filter((x) => x.id !== t.id);
    applySearch();
    loadShelf();
    toast(`Deleted “${t.title}”`, { action: "Undo", onAction: () => restoreTrack(t) });
  }
  async function restoreTrack(t) {
    try { await jsend(`api/tracks/${t.id}/restore`, "POST"); }
    catch (e) { console.error(e); toast(errText(e, "Couldn't restore that song.")); return; }
    await loadShelf();
    await reloadCurrentList();
    toast(`Restored “${t.title}”`);
  }
  // Re-fetch whichever track list is open (after an undo changes it).
  async function reloadCurrentList() {
    if ($("tracksView").hidden) return;
    if (currentTape) {
      view = await jget(`api/playlists/${currentTape.key}/tracks?sort=${currentSort}`);
    } else if (trackParent === "albums" || trackParent === "artists") {
      const name = $("tapeTitle").textContent;
      view = await jget(trackParent === "albums"
        ? `api/albums/tracks?album=${encodeURIComponent(name)}`
        : `api/artists/tracks?artist=${encodeURIComponent(name)}`);
    }
    applySearch();
  }

  // ---------- first run ----------
  $("firstRip").addEventListener("click", () => addFromLink("music"));
  $("firstFollow").addEventListener("click", () => addFromLink("podcasts"));

  // ---------- album edits ----------
  async function saveAlbum(album, { name, artist } = {}) {
    const r = await jsend("api/albums", "PATCH", { album, name, artist }).then((x) => x.json());
    await loadShelf();
    if (name && name !== album) toast(`Renamed album to “${r.album}”`);
    return r;
  }
  let albumCoverFile = null, albumEditing = false;
  // Opens in place of the album bar's ⋯ menu.
  function editAlbum() {
    clearMenu();
    albumEditing = true;
    const album = $("tapeTitle").textContent;
    $("alName").value = album;
    $("alArtist").value = "";
    albumCoverFile = null;
    const withCover = view.find((t) => t.cover);
    if (withCover) $("alCoverPreview").src = withCover.cover; else $("alCoverPreview").removeAttribute("src");
    menu.appendChild($("albumCard"));
    $("alName").focus({ preventScroll: true });
  }
  $("alCover").addEventListener("change", () => {
    albumCoverFile = $("alCover").files[0] || null;
    if (albumCoverFile) $("alCoverPreview").src = URL.createObjectURL(albumCoverFile);
  });
  const closeAlbum = () => { albumEditing = false; $("alCover").value = ""; closeMenu(); };
  $("alCancel").addEventListener("click", closeAlbum);
  // Escape or back with unsaved changes asks first; Cancel doesn't.
  async function dismissAlbum() {
    const dirty = $("alName").value.trim() !== $("tapeTitle").textContent.trim()
      || $("alArtist").value.trim() || albumCoverFile;
    if (dirty && !(await askConfirm("Discard your changes?", { ok: "Discard", danger: true }))) return;
    closeAlbum();
  }
  $("alSave").addEventListener("click", async () => {
    const album = $("tapeTitle").textContent;
    const name = $("alName").value.trim();
    const artist = $("alArtist").value.trim();
    try {
      if (albumCoverFile) {
        const fd = new FormData();
        fd.append("album", album); fd.append("cover", albumCoverFile);
        const r = await fetch("api/albums/cover", { method: "POST", body: fd });
        if (!r.ok) throw await failure(r, "POST api/albums/cover");
      }
      let final = album;
      if ((name && name !== album) || artist) final = (await saveAlbum(album, { name, artist })).album;
      closeAlbum();
      await openAlbumTracks(final);
      if (final === album) toast("Album saved");   // a rename has said so already
    } catch (e) { console.error(e); toast(errText(e, "Couldn't save the album.")); }
  });

  // Without `close`, the menu stays open (it becomes a sub-picker or a form); the
  // click mustn't then reach the close-on-outside handler.
  // `danger` colours a destructive item; `current` marks the chosen one (a sort).
  function menuItem(label, fn, close, { danger = false, current = false } = {}) {
    const item = document.createElement("div");
    item.className = "menu-item" + (danger ? " danger" : "") + (current ? " current" : "");
    item.setAttribute("role", current ? "menuitemradio" : "menuitem");
    if (current) item.setAttribute("aria-checked", "true");
    item.tabIndex = -1;
    item.textContent = label;
    if (current) item.insertAdjacentHTML("beforeend", `<span class="ico menu-tick">${ICONS.tick}</span>`);
    item.addEventListener("click", (ev) => { if (!close) ev.stopPropagation(); fn(); close?.(); });
    return item;
  }
  function menuSep() {
    const s = document.createElement("div");
    s.className = "menu-sep";
    return s;
  }
  // ---------- menus ----------
  // A menu opens as a slot under its row or bar, aligned to the row's title. An
  // open one slides shut first.
  let menuWait = 0;
  const formHome = $("formHome");
  // Forms go back home before the menu is reused.
  function clearMenu() {
    menu.querySelectorAll(".form-card").forEach((f) => formHome.appendChild(f));
    menu.innerHTML = "";
  }
  // Starts a menu; false (closing it) if it's already open.
  function beginMenu(key) {
    menuWait = 0;
    if (!menu.hidden && menu.dataset.for === String(key)) { closeMenu(); return false; }
    if (!menu.hidden && menu.isConnected) {
      const shutting = stripIds(menu.cloneNode(true));
      shutting.classList.add("steady");   // no opening animation
      menu.replaceWith(shutting);
      requestAnimationFrame(() => { shutting.hidden = true; });
      setTimeout(() => shutting.remove(), durMs("--dur-shut") + 60);
      menuWait = reducedMotion() ? 0 : durMs("--dur-shut") / 2;   // the new one starts as the old is half shut
    }
    menu.hidden = true;
    menu.dataset.for = key;
    clearMenu();
    // One drawer at a time; a list search with text stays (it's the list's results).
    closeSlot();
    document.querySelectorAll(".search-wrap:not([hidden]) input").forEach((i) => { if (!i.value) closeSearch(i); });
    return true;
  }
  function showMenuAt(e) {
    if (menu.contains(e.target)) { menu.hidden = false; return; }   // a sub-picker, in place
    openMenuUnder(e.target.closest(".sidebar li, .sidebar .list-bar"));
  }
  function openMenuUnder(anchor) {
    if (!anchor) return;
    const open = () => {
      anchor.after(menu);
      menu.dataset.row = rowKey(anchor);
      const title = anchor.querySelector(".tl-meta, .shelf-name, .browse-meta, .dl-meta, .tape-title");
      const edge = anchor.parentElement.getBoundingClientRect().left;   // the menu runs edge to edge
      menu.style.setProperty("--menu-indent", title ? `${Math.round(title.getBoundingClientRect().left - edge)}px` : "");
      menu.hidden = false;
      revealOpening(menu, anchor);
    };
    const wait = menuWait;
    menuWait = 0;
    if (wait) setTimeout(open, wait); else open();
  }
  // A drawer opening near the bottom of a scrolling list: measure its final height
  // up front and scroll by exactly what it needs, alongside the opening, on the
  // same spring (read from --ease-spring, so CSS and JS move as one).
  function revealOpening(drawer, anchor) {
    const list = anchor.closest("ul");
    if (!list) return;
    // (its contents are pinned to its bottom edge, so add them up rather than read scrollHeight)
    const height = [...drawer.children].reduce((h, c) => h + c.offsetHeight, 0);
    const need = anchor.getBoundingClientRect().bottom + height + 8 - list.getBoundingClientRect().bottom;
    if (need <= 0) return;
    const from = list.scrollTop, to = Math.min(from + need, list.scrollHeight);   // (it can grow into the space the drawer adds)
    if (reducedMotion()) { list.scrollTop = to; return; }
    const curve = springStops(), dur = durMs("--dur-open"), t0 = performance.now();
    const step = (now) => {
      const p = Math.min(1, (now - t0) / dur), i = p * (curve.length - 1), k = Math.floor(i);
      const v = k >= curve.length - 1 ? 1 : curve[k] + (curve[k + 1] - curve[k]) * (i - k);
      list.scrollTop = from + (to - from) * v;
      if (p < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }
  // A redrawn list keeps its open menu under the same row.
  function keepMenu(list) {
    if (menu.hidden || menu.isConnected || !menu.dataset.row) return;
    const row = [...list.children].find((li) => rowKey(li) === menu.dataset.row);
    if (!row) { closeMenu(); return; }
    menu.classList.add("steady");
    row.after(menu);
    requestAnimationFrame(() => menu.classList.remove("steady"));
  }
  // A menu that needs a name (New show…) becomes a field.
  // A field's → shows once there's something to add (its trigger closes it, so no ×).
  const syncAct = (act, go) => { act.hidden = !go; };
  function askInMenu(hint, done) {
    menu.innerHTML = `<div class="slot-field"><span class="ico slot-ico">${ICONS.podcast}</span><input class="slot-input" type="text" autocapitalize="sentences" enterkeyhint="done" autocomplete="off"><button class="slot-act" type="button" aria-label="Add" hidden>${ICONS.arrowRight}</button></div>`;
    const input = menu.querySelector("input"), act = menu.querySelector(".slot-act");
    input.placeholder = hint;
    input.setAttribute("aria-label", hint);
    const submit = () => { const v = input.value.trim(); if (v) { closeMenu(); done(v); } };
    input.addEventListener("input", () => syncAct(act, !!input.value.trim()));
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") { ev.preventDefault(); submit(); }
      if (ev.key === "Escape") { ev.stopPropagation(); closeMenu(); }
    });
    act.addEventListener("click", (ev) => { ev.stopPropagation(); submit(); });
    input.focus({ preventScroll: true });
  }

  // ---------- add-to-tape menu ----------
  const menu = $("plMenu");
  function openMenu(e, t) {
    if (!beginMenu(t.id)) return;
    // On a tape, taking a song off the tape comes first; deleting it from the
    // whole library is the rare, separate action below the divider.
    if (currentTape && currentTape.kind === "user") {
      menu.appendChild(menuItem("Remove from tape", () => removeFromTape(t), closeMenu));
    }
    if (Offline.supported) {
      if (Offline.keepsSingle(t.id)) menu.appendChild(menuItem("Remove from this device", () => forgetSong(t), closeMenu));
      else if (!Offline.keepsSong(t.id)) menu.appendChild(menuItem("Keep on this device", () => keepOnDevice(`“${t.title}”`, () => Offline.keepSong(t)), closeMenu));
    }
    menu.appendChild(menuItem("Edit…", () => openEdit(t)));
    menu.appendChild(menuItem("Delete from library", () => deleteTrack(t), closeMenu, { danger: true }));
    showMenuAt(e);
  }
  // Keep something on this device, and say how it went once it's down.
  async function keepOnDevice(what, keep) {
    if (!navigator.onLine) { toast("Connect to keep it on this device."); return; }
    toast(`Keeping ${what} on this device…`);
    const r = await keep();
    loadShelf();
    if (!r) return;
    if (r.full) toast("This device is out of room for more. Remove something from it first.");
    else if (r.failed) toast(`${r.got} of ${r.total} came down; the rest will when the connection's better.`);
    else toast(`${what} is on this device`);
  }
  function forgetSong(t) {
    const stays = Offline.forgetSong(t.id);
    toast(stays ? `“${t.title}” stays on this device with a tape you kept` : `Removed “${t.title}” from this device`);
    if (currentTape?.key === "device" && !stays) { view = view.filter((x) => x.id !== t.id); applySearch(); }
    loadShelf();
  }
  async function removeFromTape(t) {
    const tape = currentTape;
    try { await jsend(`api/playlists/${tape.key}/tracks/${t.id}`, "DELETE"); }
    catch (err) { console.error(err); toast(`Couldn't remove it from ${tape.name}.`); return; }
    view = view.filter((x) => x.id !== t.id);
    applySearch();
    loadShelf();
    toast(`Removed from ${tape.name}`);
  }
  // "Add to…" picker (the + button): the queue, or any tape. Distinct dataset key
  // so it doesn't clash with the ⋯ more-menu's open/close toggle on the same row.
  function openAddMenu(e, t) {
    if (!beginMenu("add" + t.id)) return;
    menu.appendChild(menuItem("Queue", () => addToQueue(t), closeMenu));
    const tapes = shelf.filter((s) => s.kind === "user");
    if (tapes.length) {
      menu.appendChild(menuSep());
      tapes.forEach((s) => menu.appendChild(menuItem(s.name, async () => {
        try {
          const r = await jsend(`api/playlists/${s.key}/tracks`, "POST", { track_id: t.id }).then((x) => x.json());
          toast(r.added ? `Added to ${r.tape}` : `Already on ${r.tape}`);
          loadShelf();
        } catch (e) { console.error(e); toast(errText(e, `Couldn't add it to ${s.name}.`)); }
      }, closeMenu)));
    }
    showMenuAt(e);
  }
  const closeMenu = () => {
    menu.hidden = true;
    delete menu.dataset.for;
    editing = null; albumEditing = false;
    setTimeout(() => { if (menu.hidden) clearMenu(); }, durMs("--dur-shut") + 60);   // after it slides shut
  };
  // A tap elsewhere closes a menu, but not a form.
  document.addEventListener("click", (e) => {
    if (!menu.hidden && !menu.contains(e.target) && !menu.querySelector(".form-card")) closeMenu();
  });

  // ---------- the bars: + to add, a list's ⋯, search ----------
  function openBarMenu(btn, items) {
    if (!beginMenu(btn.id)) return;
    // Items marked to stay open (Edit album…) turn the menu into a form.
    items.forEach((it) => menu.appendChild(!it ? menuSep() : menuItem(it[0], it[1], it[2] ? null : closeMenu, it[3])));
    openMenuUnder(btn.closest(".list-bar"));
    syncHistory();
  }
  // ---------- the slot under the library bar ----------
  // Search and + share one slot: search is a field; + offers two choices, and the
  // picked one folds into the field.
  const slot = $("libSlot"), slotInput = $("libSearch");
  const SLOT_FIELDS = {
    search: { hint: "Search your library", icon: "search", type: "search", key: "search" },
    rip: { hint: "Paste link", icon: "link", type: "url", key: "go" },
    follow: { hint: "Paste link", icon: "link", type: "url", key: "go" },
    tape: { hint: "Add tape", icon: "tape", type: "text", key: "done" },
    show: { hint: "Add show", icon: "podcast", type: "text", key: "done" },
  };
  // + adds to the tab you're on: songs and tapes under Music, shows under Podcasts.
  const SLOT_CHOICES = { music: [["rip", "Rip a song"], ["tape", "Add a tape"]],
                         podcasts: [["follow", "Follow a podcast"], ["show", "Add a show"]] };
  const slotOpen = () => !!slot.dataset.mode;
  function setSlot(m) {
    const opening = !!m && slot.hidden;
    slot.dataset.mode = m;
    if (m) slot.dataset.show = m;   // (kept while it shuts, so the contents ride in with the edge)
    if (opening) { slot.classList.add("opening"); requestAnimationFrame(() => requestAnimationFrame(() => slot.classList.remove("opening"))); }
    slotMessage("");
    slot.hidden = !m;
    if (m !== "search") showHits(false);
    $("libSearchBtn").setAttribute("aria-expanded", String(m === "search"));
    $("dlToggle").setAttribute("aria-expanded", String(!!m && m !== "search"));
    const f = SLOT_FIELDS[m];
    slotInput.tabIndex = f ? 0 : -1;
    if (f) {
      slotInput.type = f.type;
      slotInput.placeholder = f.hint;
      slotInput.enterKeyHint = f.key;
      slotInput.autocapitalize = f.type === "text" ? "sentences" : "off";
      slotInput.setAttribute("aria-label", f.hint);
      $("slotIco").innerHTML = ICONS[f.icon];
      syncSlotAct();
    }
    syncHistory();
  }
  const syncSlotAct = () => syncAct($("slotAct"), slot.dataset.mode !== "search" && !!slotInput.value.trim());
  function openSlot(m) {
    closeMenu();
    slotInput.value = "";
    setSlot(m);
    slotInput.focus({ preventScroll: true });
  }
  function closeSlot() {
    if (!slotOpen()) return;
    slotInput.value = "";   // quietly: the library search reacts only to typing
    slotInput.blur();
    setSlot("");
  }
  function chooseSlot() {
    const box = $("slotChoices");
    box.classList.remove("folding");
    box.innerHTML = "";
    SLOT_CHOICES[mode].forEach(([m, label]) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "slot-choice";
      b.textContent = label;
      b.addEventListener("click", () => {
        // The other choice narrows away as the field fades in over them: no wait.
        b.classList.add("picked");
        box.classList.add("folding");
        openSlot(m);
      });
      box.appendChild(b);
    });
    closeMenu();
    setSlot("choose");
  }
  // Adding keeps the slot open until it worked; a problem shows in the well, the text kept.
  async function submitSlot() {
    const m = slot.dataset.mode, v = slotInput.value.trim();
    if (!v || m === "search") return;
    const problem = await { rip: startRip, follow: addPodcast, tape: createTape, show: createShow }[m](v);
    if (problem) slotMessage(problem);
    else closeSlot();
  }
  function slotMessage(text) {
    $("slotMsg").textContent = text || "";
    $("slotMsg").hidden = !text;
  }
  $("dlToggle").addEventListener("click", () => (slotOpen() && slot.dataset.mode !== "search" ? closeSlot() : chooseSlot()));
  $("libSearchBtn").addEventListener("click", () => (slot.dataset.mode === "search" ? closeSlot() : openSlot("search")));
  slotInput.addEventListener("input", () => { syncSlotAct(); slotMessage(""); });
  slotInput.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeSlot(); }
    if (e.key === "Enter" && slot.dataset.mode !== "search") { e.preventDefault(); submitSlot(); }
  });
  $("slotChoices").addEventListener("keydown", (e) => { if (e.key === "Escape") { e.stopPropagation(); closeSlot(); } });
  $("slotAct").addEventListener("click", submitSlot);
  // A tape's ⋯: how to sort it (All Tracks, Singles), then what can be done to it.
  function tapeMenuItems() {
    const sorts = currentTape?.sortable
      ? SORTS.map(([k, label]) => [label, () => setSort(k), false, { current: k === currentSort }]) : [];
    const acts = [];
    if (!currentTape && trackParent === "albums") acts.push(["Edit album…", editAlbum, true]);
    if (currentTape?.kind === "user" && Offline.supported) {
      const tape = currentTape;
      acts.push(Offline.keepsTape(tape.key)
        ? ["Remove from this device", () => { Offline.forgetTape(tape.key); toast(`“${tape.name}” isn't kept on this device now`); loadShelf(); }]
        : ["Keep on this device", () => keepOnDevice(`“${tape.name}”`, () => Offline.keepTape(tape.key, tape.name, view))]);
    }
    if (currentTape?.kind === "user") acts.push(["Delete tape", deleteCurrentTape, false, { danger: true }]);
    return sorts.length && acts.length ? [...sorts, null, ...acts] : [...sorts, ...acts];
  }
  // The open list's bar: where back goes, a fresh search, and whether ⋯ has anything.
  function setListBar(backLabel) {
    $("radioBtn").hidden = trackParent !== "albums" && trackParent !== "artists";
    $("backBtn").setAttribute("aria-label", `Back to ${backLabel}`);
    closeSearch($("search"));
    $("tapeMoreBtn").hidden = !tapeMenuItems().length;
  }
  $("tapeMoreBtn").addEventListener("click", (e) => {
    e.stopPropagation();
    openBarMenu(e.currentTarget, tapeMenuItems());
  });
  $("showMoreBtn").addEventListener("click", (e) => {
    e.stopPropagation();
    openBarMenu(e.currentTarget, [
      showActions.refreshable && ["Check for new episodes", refreshCurrentShow],
      showActions.deletable && [currentShow?.refreshable ? "Unfollow" : "Delete show", deleteCurrentShow, false, { danger: true }],
    ].filter(Boolean));
  });
  // Search stays out of the way until its magnifier is tapped; closing it clears it.
  const searchBtn = (input) => document.querySelector(`[data-search="${input.id}"]`);
  function openSearch(input) {
    closeMenu();
    input.closest(".search-wrap").hidden = false;
    searchBtn(input)?.setAttribute("aria-expanded", "true");
    input.focus();
  }
  function closeSearch(input) {
    const wrap = input.closest(".search-wrap");
    if (wrap.hidden) return;
    wrap.hidden = true;
    searchBtn(input)?.setAttribute("aria-expanded", "false");
    if (input.value) { input.value = ""; input.dispatchEvent(new Event("input")); }
  }
  const openSearchInput = () =>
    [...document.querySelectorAll(".search-wrap:not([hidden]) input")].find((i) => i.offsetParent);
  document.querySelectorAll("[data-search]").forEach((btn) => btn.addEventListener("click", () => {
    const input = $(btn.dataset.search);
    if (input.closest(".search-wrap").hidden) openSearch(input); else closeSearch(input);
  }));
  document.querySelectorAll(".search-wrap input").forEach((input) => input.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { e.preventDefault(); closeSearch(input); }
  }));

  // ---------- downloads ----------
  let dlEvt = null, dlPrev = {};
  // Rip a link (music) or follow a feed (podcasts): the slot asks for it, then
  // closes, and the downloads row shows how it's going.
  function addFromLink(m) {
    if (mode !== m) setMode(m);
    openSlot(m === "music" ? "rip" : "follow");
  }
  async function startRip(url) {
    try {
      const r = await jsend("api/downloads", "POST", { url }).then((x) => x.json());
      toast(r.playlist ? `Ripping ${r.queued} songs into a new tape, “${r.playlist}”` : "Ripping…");
      // Count these as in flight, so even an instant result (already in the
      // library) gets announced.
      (r.job_ids || []).forEach((id) => { dlPrev[id] = { finished: false }; });
      handleJobs(await jget("api/downloads"));   // the row appears at once
    } catch (err) { console.error(err); return errText(err, "Couldn't start that rip."); }
  }
  async function addPodcast(url) {
    try {
      const r = await jsend("api/podcast/add", "POST", { url }).then((x) => x.json());
      const msg = r.assigned ? `Added to “${r.assigned.title}”`
        : r.loose ? "Added to Unsorted episodes"
        : r.created === false ? `${r.added} new episode${r.added === 1 ? "" : "s"}`
        : `Following “${r.title}”`;
      toast(msg);
      openPodcasts();
    } catch (err) { console.error(err); return errText(err, "Couldn't add that — check the link."); }
  }
  // The downloads row: shown while there are jobs, its list opened by a tap.
  function setDlList(open) {
    $("dlList").hidden = !open;
    $("dlSummary").setAttribute("aria-expanded", String(open));
  }
  $("dlSummary").addEventListener("click", () => setDlList($("dlList").hidden));
  function summariseDl() {
    const jobs = [...$("dlList").children];
    $("dlPanel").hidden = !jobs.length;
    if (!jobs.length) { setDlList(false); return; }
    const busy = jobs.filter((li) => li.classList.contains("queued") || li.classList.contains("running")).length;
    const failed = jobs.filter((li) => li.classList.contains("error")).length;
    const n = (k, one, many) => `${k} ${k === 1 ? one : many}`;
    $("dlSummaryText").textContent = busy ? `Downloading ${n(busy, "item", "items")}…`
      : failed ? `${n(failed, "download", "downloads")} failed` : `${n(jobs.length, "download", "downloads")} finished`;
    $("dlPanel").classList.toggle("failed", !busy && failed > 0);
  }
  function openDlStream() {
    if (dlEvt) return;  // already streaming
    jget("api/downloads").then(handleJobs).catch(() => {});   // recent results too
    dlEvt = new EventSource("api/downloads/stream");
    dlEvt.onmessage = (e) => handleJobs(JSON.parse(e.data));
    dlEvt.addEventListener("done", closeDlStream);
    // transient drops auto-reconnect; nothing to do on error
  }
  function closeDlStream() {
    if (dlEvt) { dlEvt.close(); dlEvt = null; }
  }
  // What a finished job means, in words. `t` is the track (or episode title).
  function jobOutcomeText(j) {
    const name = j.track ? j.track.title : j.message;
    if (j.status === "error") return j.message || "Couldn't rip that link.";
    if (j.kind === "podcast") return `Downloaded “${name}”`;
    if (j.outcome === "exists") return `You already have “${name}”`;
    if (j.outcome === "duplicate") return `Same recording as “${name}” — kept the one you have`;
    return `Added “${name}”`;
  }
  /** A waiting job's line, and whether its step has no percentage (the bar pulses). */
  function jobLine(j) {
    const m = j.message, pct = Math.round(j.progress);
    if (j.status === "queued") return [m ? `${m} · ${j.url}` : `Waiting… ${j.url}`, false];
    if (j.kind === "podcast" || m === "downloading") return [`Downloading · ${pct}%`, false];
    if (!m) return ["Finding the audio…", true];
    return pct < 100 ? [`${m} · ${pct}%`, false] : [m, true];
  }
  function handleJobs(jobs) {
    // A job we saw queued/running is now finished → announce it once and route
    // the follow-up (shelf refresh for music, play-when-ready for podcasts).
    let musicCompleted = false;
    for (const j of jobs) {
      const prev = dlPrev[j.id];
      const finished = j.status === "done" || j.status === "error";
      if (prev && !prev.finished && finished) {
        if (j.kind === "podcast") onPodcastJobDone(j.episode_id);
        else {
          musicCompleted = true;
          if (j.status === "done") document.querySelectorAll(`.yt-row[data-url="${CSS.escape(j.url)}"]`).forEach((r) => ytState(r, "owned"));
          toast(jobOutcomeText(j), j.track && j.status === "done" ? { action: "Play", onAction: () => playFromList([j.track], 0) } : undefined);
        }
      }
    }
    dlPrev = {};
    jobs.forEach((j) => { dlPrev[j.id] = { finished: j.status === "done" || j.status === "error" }; });
    if (musicCompleted) onDownloadDone();

    const el = $("dlList");
    el.innerHTML = "";
    jobs.forEach((j) => {
      const li = document.createElement("li");
      li.className = "dl-job " + j.status;
      li.dataset.job = j.id;
      if (j.status === "queued" || j.status === "running") {
        li.innerHTML = `<div class="dl-msg"></div>
          <div class="dl-bar"><div class="dl-bar-fill" style="width:${j.progress}%"></div></div>`;
        const [text, busy] = jobLine(j);
        li.querySelector(".dl-msg").textContent = text;
        if (busy) {
          li.classList.add("busy");
          li.querySelector(".dl-bar-fill").style.animationDelay = `-${performance.now() % 1400}ms`;
        }
      } else {
        // Finished: what happened, what it was saved as, and what to do next.
        li.innerHTML = `<div class="dl-row"><div class="dl-meta"><div class="dl-msg"></div><div class="dl-sub"></div></div>
          <div class="dl-actions"></div>
          <button class="dl-dismiss" title="Dismiss" aria-label="Dismiss">${ICONS.x}</button></div>`;
        li.querySelector(".dl-msg").textContent = jobOutcomeText(j);
        const sub = j.status === "error" ? j.url
          : j.track ? [j.track.artist, j.track.album].filter(Boolean).join(" · ") || "No artist or album yet" : "";
        li.querySelector(".dl-sub").textContent = sub;
        const actions = li.querySelector(".dl-actions");
        if (j.track && j.status === "done") {
          const play = document.createElement("button");
          play.className = "btn btn-ghost dl-act"; play.textContent = "Play";
          play.addEventListener("click", () => playFromList([j.track], 0));
          actions.appendChild(play);
          const add = document.createElement("button");
          add.className = "btn btn-ghost dl-act"; add.textContent = "Add to…";
          add.addEventListener("click", (e) => { e.stopPropagation(); openAddMenu(e, j.track); });
          actions.appendChild(add);
          if (j.outcome === "added") {
            const edit = document.createElement("button");
            edit.className = "btn btn-ghost dl-act"; edit.textContent = "Edit";
            edit.addEventListener("click", (e) => { e.stopPropagation(); openEdit(j.track, li); });
            actions.appendChild(edit);
          }
        }
        li.querySelector(".dl-dismiss").addEventListener("click", async () => {
          li.remove();
          summariseDl();
          try { await jsend(`api/downloads/${j.id}`, "DELETE"); } catch (_) { /* best effort */ }
        });
      }
      el.appendChild(li);
    });
    keepMenu(el);
    summariseDl();
    if (jobs.some((j) => j.status === "queued" || j.status === "running")) openDlStream();
  }
  async function onDownloadDone() {
    historyRows = null;
    await loadShelf();
    if (!$("tracksView").hidden) {
      const s = shelf.find((x) => x.name === $("tapeTitle").textContent);
      if (s && (s.key === "all" || s.key === "singles")) openTape(s.key, s.name, s.kind);
    }
  }

  // ---------- playstate persistence ----------
  let saveTimer = null, sessTimer = null, lastMusicSave = 0;
  function savePlaystate() {
    const cur = currentTrack();
    if (cur && cur.kind === "episode") {
      // Per-episode position is the source of truth; the session snapshot (queue +
      // cursor) just lets a reload restore the podcast deck. Separate 'podcast'
      // context → never clobbers the music session.
      saveEpisodeProgress(cur);
      savePodcastSession();
      return;
    }
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => jsend("api/playstate", "PUT",
      { context: "music", queue: queue.map((t) => t.id), index: qi, position: audio.currentTime || 0 }), 400);
  }
  // Save just the podcast deck snapshot (no position — that rides on the episode).
  // Safe to call on load, unlike saveEpisodeProgress which would store currentTime 0.
  function savePodcastSession() {
    clearTimeout(sessTimer);
    sessTimer = setTimeout(() => jsend("api/playstate", "PUT",
      { context: "podcast", queue: queue.map((t) => t.id), index: qi }), 400);
  }
  // Per-episode resume — debounced; the resume point lives on the episode.
  let epSaveTimer = null, lastEpSave = 0, resumeTarget = 0;
  // Seek the loaded episode to its saved position. Handles the case where metadata
  // is already available (re-tapping a loaded episode → loadedmetadata won't fire
  // again). resumeTarget gates saving until we've actually reached the point, so an
  // early timeupdate at ~0 can't clobber the saved position back to the start.
  function resumeEpisodeTo(pos) {
    resumeTarget = pos || 0;
    if (!resumeTarget) return;
    const seek = () => { try { audio.currentTime = resumeTarget; } catch (_) { /* not seekable yet */ } };
    if (audio.readyState >= 1) seek();
    else audio.addEventListener("loadedmetadata", seek, { once: true });
  }
  function saveEpisodeProgress(t) {
    const pos = audio.currentTime || 0;
    t.position = pos;
    clearTimeout(epSaveTimer);
    epSaveTimer = setTimeout(() =>
      jsend(`api/podcast/episodes/${t.id}/progress`, "PUT", { position: pos }).catch(() => {}), 800);
  }
  function maybeSaveEpisodeTick(t) {
    // Hold off until playback reaches the resume point, so the first tick (at ~0,
    // before the seek lands) can't overwrite a saved position with the start.
    if (resumeTarget) {
      if (audio.currentTime < resumeTarget - 2) return;
      resumeTarget = 0;
    }
    const now = Date.now();
    if (now - lastEpSave < 5000) return;   // throttle the timeupdate firehose
    lastEpSave = now;
    saveEpisodeProgress(t);
  }
  async function restorePlaystate() {
    // Restores whichever context (music or podcast) was last active — the server
    // returns the most-recently-updated session, hydrated.
    const ps = await jget("api/playstate");
    if (!ps.queue || !ps.queue.length) return;
    const idx = Math.min(ps.index || 0, ps.queue.length - 1);
    const cur = ps.queue[idx];
    if (!cur) return;
    // Don't auto-fetch an undownloaded episode on a passive reload — you can only
    // resume what you already have; tapping it will download as usual.
    if (cur.kind === "episode" && cur.status !== "ready" && !canStreamRemote(cur)) return;
    queue = ps.queue;   // already hydrated server-side
    baseQueue = queue.slice();
    qi = idx;
    loadCurrent(false);   // episode resume is handled inside loadCurrent
    if (cur.kind !== "episode") {
      audio.addEventListener("loadedmetadata", function once() {
        audio.currentTime = ps.position || 0;
        audio.removeEventListener("loadedmetadata", once);
      });
    }
  }

  // ---------- events ----------
  // The transport keys give a short buzz under the thumb, like a deck's keys.
  const key = (fn) => () => { navigator.vibrate?.(12); fn(); };
  playBtn.addEventListener("click", key(togglePlay));
  $("prevBtn").addEventListener("click", key(() => prev()));
  $("nextBtn").addEventListener("click", key(() => next(true)));
  $("miniPlay").addEventListener("click", key(togglePlay));
  $("miniNext").addEventListener("click", key(() => next(true)));
  // Tap the tape: full screen, just the cassette (its gestures are below).
  const immersive = () => app.classList.contains("immersive");
  const fullTape = () => immersive() || holding();
  const NOT_TAPE = ".controls, .upnext, .nav-toggle, .menu";   // what a tap or swipe there is for, not the tape's
  let swiped = false;   // a swipe on the tape isn't also a tap
  cassette.addEventListener("click", (e) => {
    if (swiped) { swiped = false; return; }
    if (fullTape()) return;   // the full-screen gestures handle it
    e.stopPropagation();
    DeckFX.setImmersive(true);
  });

  // ---------- swipes ----------
  // On the tape: left or right skips to the next or previous song, up opens
  // Up Next, and down puts a held tape back. On the mini player: up lifts it.
  const main = document.querySelector(".main");
  const SWIPE = 60, CLOSE = 110;
  let touch = null;
  main.addEventListener("touchstart", (e) => {
    swiped = false;   // a new gesture: whatever the last swipe was, it's over
    if (e.touches.length !== 1 || e.target.closest(NOT_TAPE)) { touch = null; return; }
    const p = e.touches[0];
    touch = { x: p.clientX, y: p.clientY, t: performance.now(), axis: null, onTape: !!e.target.closest("#cassette") };
  }, { passive: true });
  main.addEventListener("touchmove", (e) => {
    if (!touch) return;
    const p = e.touches[0], [dx, dy] = heldDelta(p.clientX - touch.x, p.clientY - touch.y);
    if (!touch.axis && Math.hypot(dx, dy) > 10) touch.axis = Math.abs(dx) > Math.abs(dy) ? "x" : "y";
    if (touch.axis === "y" && dy > 0 && holding()) {
      main.classList.add("dragging");
      main.style.setProperty("--drag", `${dy}px`);   // the tape follows the finger down
    }
  }, { passive: true });
  main.addEventListener("touchend", (e) => {
    if (!touch) return;
    const p = e.changedTouches[0], [dx, dy] = heldDelta(p.clientX - touch.x, p.clientY - touch.y);
    const fast = Math.abs(dy) / (performance.now() - touch.t) > 0.6;
    if (main.classList.contains("dragging")) {
      swiped = true;
      main.classList.remove("dragging");
      main.style.removeProperty("--drag");
      if (dy > CLOSE || (dy > 40 && fast)) closeDeck();
    } else if (touch.axis === "y" && dy < -SWIPE && fullTape()) {
      swiped = true;
      setUpNext(true);
    } else if (touch.axis === "y" && dy > SWIPE && immersive()) {
      swiped = true;
      app.classList.toggle("nav-collapsed");   // on its side, the library slides out beside the tape (and back)
    } else if (touch.axis === "x" && touch.onTape && Math.abs(dx) > SWIPE) {
      swiped = true;
      navigator.vibrate?.(12);
      if (dx < 0) next(true); else prev();
    }
    touch = null;
  }, { passive: true });
  // ---------- full-screen tape: the tape is the control ----------
  // With just the tape on screen (held, on its side, or after tapping the
  // tape) there are no buttons:
  //   tap it                      play / pause
  //   swipe left / right          next / previous song (above)
  //   press and hold a side       rewind / fast-forward while held
  //   swipe up                    Up Next (above)
  //   swipe down                  put it back, or the library beside it (above)
  //   shake the phone             shuffle (below; works whenever it's playing)
  // A small icon flashes over the tape to say what happened (the words are
  // for screen readers; full screen is about the tape, not labels).
  const hint = $("gestureHint");
  let hintTimer = 0;
  function showHint(icon, text) {
    hint.innerHTML = icon || `<span>${text}</span>`;
    hint.setAttribute("aria-label", text);
    hint.classList.add("show");
    clearTimeout(hintTimer);
    hintTimer = setTimeout(() => hint.classList.remove("show"), 800);
    navigator.vibrate?.(12);
  }
  const HOLD_MS = 450, WIND_STEP_S = 2.5, WIND_EVERY_MS = 120;
  const zoneAt = (e) => {   // left, middle or right third of the tape's side of the screen
    const f = along(main.getBoundingClientRect(), e);
    return f < 1 / 3 ? -1 : f > 2 / 3 ? 1 : 0;
  };
  let hold = null, winding = false;
  main.addEventListener("pointerdown", (e) => {
    if (!fullTape() || e.target.closest(NOT_TAPE)) return;
    const zone = zoneAt(e);
    if (!zone) return;
    hold = { x: e.clientX, y: e.clientY, timer: setTimeout(() => {   // held: wind the tape
      winding = true;
      showHint(zone > 0 ? ICONS.next : ICONS.prev, zone > 0 ? "Fast-forward" : "Rewind");
      hold.wind = setInterval(() => skipBy(zone * WIND_STEP_S), WIND_EVERY_MS);
    }, HOLD_MS) };
  });
  main.addEventListener("pointermove", (e) => {
    if (hold && !winding && Math.hypot(e.clientX - hold.x, e.clientY - hold.y) > 12) { clearTimeout(hold.timer); hold = null; }   // a swipe
  });
  const endHold = () => { if (hold) { clearTimeout(hold.timer); clearInterval(hold.wind); hold = null; } };
  main.addEventListener("pointerup", endHold);
  main.addEventListener("pointercancel", () => { endHold(); winding = false; });
  main.addEventListener("contextmenu", (e) => { if (fullTape()) e.preventDefault(); });   // a long press winds, no menu
  main.addEventListener("click", (e) => {
    if (!fullTape() || e.target.closest(NOT_TAPE)) return;
    if (winding) { winding = false; return; }
    if (swiped) { swiped = false; return; }
    togglePlay();
    showHint(audio.paused ? ICONS.pause : ICONS.play, audio.paused ? "Paused" : "Playing");
  });

  // Shake to shuffle: two hard jolts within a second while tapes is on
  // screen and music is playing (walking with it doesn't come close).
  const JOLT = 18;   // m/s², gravity excluded
  let jolts = [], lastShuffle = 0;
  window.addEventListener("devicemotion", (e) => {
    const a = e.acceleration;
    if (!a || a.x == null || document.hidden || qi < 0 || activeIsEpisode()) return;
    const now = performance.now();
    if (Math.hypot(a.x, a.y, a.z) < JOLT || now - lastShuffle < 2000) return;
    if (jolts.length && now - jolts[jolts.length - 1] < 150) return;   // the same jolt, still settling
    jolts = jolts.filter((t) => now - t < 1000).concat(now);
    if (jolts.length < 2) return;
    jolts = [];
    lastShuffle = now;
    setOrder("shuffle");
    showHint(ICONS.shuffle, "Shuffled");
  });

  let miniY = null;
  $("mini").addEventListener("touchstart", (e) => { miniY = e.touches[0].clientY; }, { passive: true });
  $("mini").addEventListener("touchend", (e) => {
    if (miniY !== null && miniY - e.changedTouches[0].clientY > 40) openDeck();
    miniY = null;
  }, { passive: true });
  // A phone turned on its side is for listening: the tape fills the screen
  // (a tap brings the controls back); upright again, the deck returns.
  const sideways = window.matchMedia("(max-height: 480px) and (orientation: landscape)");
  const onSideways = () => {
    if (sideways.matches) app.classList.add("nav-collapsed");
    DeckFX.setImmersive(sideways.matches);
    syncHistory();
  };
  sideways.addEventListener("change", onSideways);
  onSideways();
  DeckFX.meter.attach(audio);
  $("orderBtn").addEventListener("click", () => {
    const modes = Object.keys(ORDERS);
    setOrder(modes[(modes.indexOf(playOrder()) + 1) % modes.length]);
  });
  async function setSort(v) {
    if (!currentTape) return;
    currentSort = v;
    try { localStorage.setItem(`tapes-sort-${currentTape.key}`, currentSort); } catch (_) { /* private mode */ }
    view = await navGet(`api/playlists/${currentTape.key}/tracks?sort=${currentSort}`);
    applySearch();   // re-render, honouring any active search text
  }
  // Back to Albums or Artists fetches the list again: an edit, rename or delete
  // in the list just left may have changed its names and counts.
  $("backBtn").addEventListener("click", async () => {
    if (trackParent !== "albums" && trackParent !== "artists") { showView("shelf"); return; }
    if (currentBrowse !== trackParent) setBrowse(trackParent);
    showView("browse");
    try { browseRows = await jget(currentBrowse === "albums" ? "api/albums" : "api/artists"); applyBrowseSearch(); } catch (_) { /* keep the old list */ }
  });
  $("browseBack").addEventListener("click", () => showView("shelf"));
  $("browseSearch").addEventListener("input", debounce(applyBrowseSearch, 120));
  let metaPolling = false, metaTimer = null;
  function resetMetaPanel() {
    if (metaTimer) { clearTimeout(metaTimer); metaTimer = null; }
    metaPolling = false;
    $("metaPanel").hidden = true;
    $("metaEnrichBtn").disabled = false;
  }
  async function pollMetaProgress() {
    let state;
    try { state = await jget("api/metadata/enrich"); } catch (_) { return; }
    $("metaStatus").textContent = state.running
      ? (state.total ? `Filling metadata… ${state.done}/${state.total}` : "Filling metadata…")
      : !state.total ? "Nothing to fill."
      : state.unsure ? `Done. ${state.unsure} of ${state.total} still need a year or genre: nothing was sure of them.`
      : `Filled ${state.total} track${state.total === 1 ? "" : "s"}.`;
    if (state.running) { metaTimer = setTimeout(pollMetaProgress, 2000); return; }
    metaPolling = false;
    $("metaEnrichBtn").disabled = false;
    if (currentBrowse === "albums") {
      try { browseRows = await jget("api/albums"); applyBrowseSearch(); } catch (_) { /* keep the old list */ }
    }
  }
  $("metaEnrichBtn").addEventListener("click", async () => {
    $("metaEnrichBtn").disabled = true;
    $("metaPanel").hidden = false;
    try { await jsend("api/metadata/enrich", "POST", {}); }
    catch (e) { console.error(e); toast(errText(e, "Couldn't start the metadata pass.")); resetMetaPanel(); return; }
    metaPolling = true;
    pollMetaProgress();
  });
  // ---------- the library search: the server's best few of each kind, in place of the shelf ----------
  const HIT_KINDS = [["artists", "Artists", ICONS.artist], ["albums", "Albums", ICONS.disc], ["songs", "Songs", ICONS.note],
                     ["shows", "Shows", ICONS.podcast], ["episodes", "Episodes", ICONS.podcast]];
  let hitToken = 0;
  function showHits(on) {
    if (!on) hitToken++;
    sidebar.classList.toggle("searching", on);
    $("hitList").hidden = !on;
  }
  async function runSearch(kind = null, offset = 0, youtube = false) {
    const q = slotInput.value.trim();
    if (!q) { showHits(false); return; }
    const tok = ++hitToken;
    let found;
    try { found = await jget(`api/search?q=${encodeURIComponent(q)}` + (kind ? `&kind=${kind}&offset=${offset}` : "")); }
    catch (e) { console.error(e); return; }
    if (tok !== hitToken || slot.dataset.mode !== "search") return;
    renderHits(found, q, kind, offset, youtube);
    showHits(true);
  }
  function hitRow(kind, icon, items, i) {
    const r = items[i];
    const li = document.createElement("li");
    li.tabIndex = 0;
    li.className = "hit-row";
    const cover = kind === "albums" ? coverOf(r, true)
      : kind === "shows" ? r.has_image && M.epShowCoverBase + r.id : kind !== "artists" && artUrl(r, true);
    li.innerHTML = `${coverHtml(cover, icon)}<span class="browse-meta"><span class="browse-name"></span><span class="browse-sub"></span></span>`;
    coverFallback(li, icon);
    li.querySelector(".browse-name").textContent = r.name || r.title;
    li.querySelector(".browse-sub").textContent = kind === "artists" ? `${plural(r.albums, "album")} · ${plural(r.count, "song")}`
      : kind === "albums" ? [r.artist, r.year, r.genre].filter(Boolean).join(" · ")
      : kind === "shows" ? (r.source_type === "youtube" ? "YouTube" : "RSS") : subLine(r);
    li.addEventListener("click", () => {
      if (kind === "songs") { playFromList(items, i); return; }
      if (kind === "episodes") { playEpisode(items, i); return; }
      closeSlot();
      if (kind === "shows") { setMode("podcasts"); openShow(r); return; }
      if (kind === "albums") openAlbumTracks(r.name); else openArtistTracks(r.name);
    });
    return li;
  }
  function renderHits(found, q, kind, offset, youtube) {
    const el = $("hitList");
    if (offset) el.querySelector(".hit-more")?.remove();
    else el.innerHTML = "";
    HIT_KINDS.filter(([k]) => found[k]?.total).forEach(([k, label, icon]) => {
      const { items, total } = found[k];
      if (!offset) {
        const head = document.createElement("li");
        head.className = "hit-head";
        head.innerHTML = `<span></span><span>${total}</span>`;
        head.firstChild.textContent = label;
        el.appendChild(head);
      }
      items.forEach((_, i) => el.appendChild(hitRow(k, icon, items, i)));
      const shown = offset + items.length;
      if (shown >= total) return;
      const more = document.createElement("li");
      more.className = "hit-more";
      more.tabIndex = 0;
      more.textContent = kind ? "More" : `All ${total} ${label.toLowerCase()} ›`;
      more.addEventListener("click", () => runSearch(k, kind ? shown : 0));
      el.appendChild(more);
    });
    if (!el.children.length) {
      el.innerHTML = `<div class="empty-note"></div>`;
      el.firstChild.textContent = `Nothing in your library matches “${q}”.`;
    }
    if (!offset && !kind && (!found.songs?.total || youtube)) offerYouTube(q, el);
  }
  // ---------- from YouTube, when the library has no such song ----------
  // A search that finds no owned songs offers the top YouTube videos too:
  // a click rips one through the same path the rip slot uses.
  async function offerYouTube(q, el) {
    const tok = hitToken;
    const head = document.createElement("li");
    head.className = "hit-head";
    head.textContent = "From YouTube";
    const note = document.createElement("li");
    note.className = "empty-note";
    note.textContent = "Searching YouTube…";
    el.append(head, note);
    let vids;
    try { vids = await jget(`api/youtube/search?q=${encodeURIComponent(q)}&limit=6`); }
    catch (e) {
      if (e.status !== 409) note.textContent = "Couldn't reach YouTube just now.";
      return;
    }
    if (tok !== hitToken || slot.dataset.mode !== "search") return;
    if (!vids.length) { note.textContent = "No videos found."; return; }
    note.replaceWith(...vids.map(ytRow));
  }
  function ytRow(v) {
    const li = document.createElement("li");
    li.className = "yt-row";
    li.dataset.url = v.url;
    li.innerHTML = `<img class="yt-thumb" alt="" loading="lazy">`
      + `<span class="browse-meta"><span class="browse-name"></span><span class="browse-sub"></span></span>`
      + `<span class="yt-state"></span>`;
    li.querySelector(".yt-thumb").src = v.thumb;
    li.querySelector(".browse-name").textContent = v.title;
    li.querySelector(".browse-sub").textContent = [v.channel, v.duration && fmt(v.duration)].filter(Boolean).join(" · ");
    ytState(li, v.owned ? "owned" : v.queued ? "queued" : "rip");
    return li;
  }
  /** A YouTube row's state: owned, queued, or rippable (the whole row rips it). */
  function ytState(li, state) {
    const cell = li.querySelector(".yt-state");
    li.onclick = null;
    if (state === "owned") { cell.replaceChildren(haveMark()); return; }
    if (state === "queued") { cell.textContent = "Queued"; return; }
    const rip = ripBtn(async () => {
      const msg = await startRip(li.dataset.url);
      if (msg) { toast(msg); return; }
      ytState(li, "queued");
    });
    cell.replaceChildren(rip);
    li.onclick = () => rip.click();
  }
  $("libSearch").addEventListener("input", debounce(() => { if (slot.dataset.mode === "search") runSearch(); }, 250));
  $("modeMusic").addEventListener("click", () => setMode("music"));
  $("modePods").addEventListener("click", () => setMode("podcasts"));
  $("edCancel").addEventListener("click", closeEdit);
  $("edSave").addEventListener("click", saveEdit);
  $("editCard").addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); saveEdit(); }
  });
  $("epBack").addEventListener("click", () => showView("podcasts"));
  $("slBack").addEventListener("click", () => showView("shelf"));
  [...$("slTabs").children].forEach((b) =>
    b.addEventListener("click", () => {
      slTab = b.dataset.t;
      [...$("slTabs").children].forEach((x) => x.classList.toggle("active", x === b));
      openShortlist();
    }));
  [...$("epFilter").children].forEach((b) =>
    b.addEventListener("click", () => {
      epFilter = b.dataset.f;
      localStorage.setItem("tapes-ep-filter", epFilter);
      updateEpFilterBtns();
      applyEpisodeSearch();
    }));
  $("epSearch").addEventListener("input", debounce(applyEpisodeSearch, 120));

  // A song that can't play (missing or damaged file): say so and move on, but
  // stop after three failures in a row rather than racing through the queue.
  let playErrors = 0;
  audio.addEventListener("error", async () => {
    const t = currentTrack();
    if (!t || !audio.getAttribute("src")) return;
    // A dropped connection isn't a bad file (browsers often report it as an
    // unsupported source): if the server can't be reached, hold the place and
    // resume once it's back instead of skipping.
    if (held || !(await serverReachable())) {
      // Out of reach: play on from what's on the device, else wait for the connection.
      const kept = Offline.src(t) ? -1 : queue.findIndex((x, k) => k > qi && Offline.src(x));
      if (kept > 0) { go(kept, true); return; }
      holdForReconnect();
      return;
    }
    if (t.kind === "episode") { toast("Couldn't play this episode."); return; }
    t.unavailable = true;
    [...$("trackList").children].forEach((li) => {
      if (Number(li.dataset.id) === t.id) li.classList.add("unavailable");
    });
    playErrors += 1;
    if (playErrors >= 3 || qi + 1 >= queue.length) {
      toast(`Couldn't play “${t.title}”.` + (playErrors >= 3 ? " Several songs in a row failed, so playback stopped." : ""));
      playErrors = 0;
      return;
    }
    toast(`Couldn't play “${t.title}” — skipping`);
    next(true);
  });
  audio.addEventListener("playing", () => { playErrors = 0; });

  // ---------- offline ----------
  // The service worker keeps the app and its lists available offline (see
  // static/js/sw.js); audio still needs the server. When the connection drops
  // mid-song, say so, keep the place, and pick up there once it's back.
  if ("serviceWorker" in navigator) {
    window.addEventListener("load", () => {
      navigator.serviceWorker.register("sw.js", { scope: "./" })
        .catch((err) => console.warn("Service worker registration failed:", err));
    });
  }
  let held = null;          // { time, playing } while waiting to reconnect
  let reconnectTimer = null;
  async function serverReachable() {
    if (!navigator.onLine) return false;
    try { return (await fetch("healthz", { cache: "no-store" })).ok; }
    catch (_) { return false; }
  }
  function holdForReconnect() {
    const spot = { src: audio.currentSrc || audio.src, time: audio.currentTime || 0, playing: !audio.paused };
    if (held) {
      // Another failed load while waiting means a song was picked (or picked
      // again) offline: follow it, and play it once we're back.
      held = { ...spot, time: spot.src === held.src ? held.time : 0, playing: true };
      return;
    }
    held = spot;
    toast("Offline — reconnecting…");
    // navigator.onLine misses a dead Wi-Fi or a server restart, so also poll.
    reconnectTimer = setInterval(async () => {
      if (await serverReachable()) resumeAfterReconnect();
    }, 5000);
  }
  function resumeAfterReconnect() {
    if (!held) return;
    // A different song picked while offline starts from the top and plays.
    const same = (audio.currentSrc || audio.src) === held.src;
    const time = same ? held.time : 0, playing = same ? held.playing : true;
    held = null;
    clearInterval(reconnectTimer);
    toast("Back online");
    audio.addEventListener("loadedmetadata", function once() {
      audio.removeEventListener("loadedmetadata", once);
      audio.currentTime = time;
      if (playing) audio.play().catch(() => { /* needs a tap */ });
    });
    audio.load();
  }
  window.addEventListener("offline", () => {
    if (!audio.paused) toast("You're offline. This song plays on as far as it has loaded.");
  });
  window.addEventListener("online", () => { markOffline(); if (held) resumeAfterReconnect(); });
  window.addEventListener("offline", markOffline);
  // (When the next song comes down while this one plays, it's joined from the device instead.)
  Offline.onChange(() => { markOffline(); const i = upcomingIndex(); if (i >= 0 && Offline.src(queue[i])) prefetchNext(); });
  // (A song on the device needs no connection: a moment's wait there is just the start.)
  audio.addEventListener("waiting", () => {
    const t = currentTrack();
    if (!navigator.onLine && !(t && Offline.src(t))) holdForReconnect();
  });
  $("upnextBar").addEventListener("click", toggleUpNext);
  // Like songs, a deleted tape goes to the trash; the toast's Undo brings it
  // back with its track list. The songs themselves never leave the library.
  async function deleteCurrentTape() {
    if (!currentTape) return;
    const tape = currentTape;
    try { await jsend(`api/playlists/${tape.key}`, "DELETE"); }
    catch (e) { console.error(e); toast(errText(e, "Couldn't delete the tape.")); return; }
    currentTape = null;
    showView("shelf");
    loadShelf();
    toast(`Deleted the tape “${tape.name}”`, { action: "Undo", onAction: async () => {
      try { await jsend(`api/playlists/${tape.key}/restore`, "POST"); }
      catch (e) { console.error(e); toast(errText(e, "Couldn't bring the tape back.")); return; }
      await loadShelf();
      toast(`Restored “${tape.name}”`);
    } });
  }
  $("navToggle").addEventListener("click", () => app.classList.toggle("nav-collapsed"));
  // Desktop: a click outside the library collapses it, except on the deck's
  // controls (play, skip, scrubber…), menus and dialogs, so playing a song
  // doesn't also hide the list.
  document.addEventListener("click", (e) => {
    // Full screen: the library stays out until a swipe puts it away (a tap on
    // the tape is a gesture).
    if (isMobile() || immersive() || app.classList.contains("nav-collapsed") || !e.target.isConnected) return;
    const t = e.target;
    if (t.closest(".sidebar, button, a, input, select, textarea, [role='slider'], [role='menu'], .menu, .toast, .upnext, #navToggle")) return;
    app.classList.add("nav-collapsed");
  });
  $("miniOpen").addEventListener("click", openDeck);
  $("search").addEventListener("input", debounce(applySearch, 120));
  async function createTape(name) {
    try { await jsend("api/playlists", "POST", { name }); } catch (e) { return errText(e, "Couldn't create that. Try again."); }
    loadShelf();
    toast(`Created the tape “${name}”`);
  }
  async function createShow(name) {
    try { await jsend("api/podcast/shows", "POST", { name }); } catch (e) { return errText(e, "Couldn't create that. Try again."); }
    showsData = null;
    openPodcasts();
    toast(`Created the show “${name}”`);
  }

  audio.addEventListener("play", () => {
    cassette.classList.add("playing"); updateMini(); reels.start(); DeckFX.meter.wake();
    const t = currentTrack();
    // Play counts are a music-catalog thing (no Play row for episodes).
    if (t && t.kind !== "episode" && t.id !== lastPlayed) {
      lastPlayed = t.id; jsend("api/plays", "POST", { track_id: t.id });
    }
  });
  audio.addEventListener("pause", () => {
    cassette.classList.remove("playing"); updateMini(); savePlaystate(); reels.stop();
  });
  audio.addEventListener("ended", () => {
    const t = currentTrack();
    if (t && t.kind === "episode") markEpisodePlayed(t);
    next(false);
  });
  audio.addEventListener("loadedmetadata", () => { durTime.textContent = fmt(audio.duration); });
  audio.addEventListener("timeupdate", () => {
    if (!scrubbing) {   // don't fight the user's drag
      curTime.textContent = fmt(audio.currentTime);
      if (audio.duration) paintScrub(audio.currentTime / audio.duration);
    }
    const t = currentTrack();
    updatePositionState();
    if (t && t.kind === "episode") maybeSaveEpisodeTick(t);
    else if (t && !audio.paused && Date.now() - lastMusicSave > 15000) {
      lastMusicSave = Date.now();   // keep the saved playhead fresh while playing
      savePlaystate();
    }
  });
  // Scrub: press, drag and release (mouse or finger). While dragging the fill,
  // thumb and time follow the pointer; the seek happens on release.
  let scrubbing = false;
  const scrubFrac = (e) => Math.min(1, Math.max(0, along(scrub.getBoundingClientRect(), e)));
  function paintScrub(frac) {
    scrubFill.style.width = frac * 100 + "%";
    $("scrubThumb").style.left = frac * 100 + "%";
    scrub.setAttribute("aria-valuenow", String(Math.round(frac * 100)));
    $("miniFill").style.width = frac * 100 + "%";
  }
  scrub.addEventListener("pointerdown", (e) => {
    if (!audio.duration) return;
    scrubbing = true;
    scrub.classList.add("dragging");
    try { scrub.setPointerCapture(e.pointerId); } catch (_) { /* ignore */ }
    const f = scrubFrac(e);
    paintScrub(f);
    curTime.textContent = fmt(f * audio.duration);
  });
  scrub.addEventListener("pointermove", (e) => {
    if (!scrubbing) return;
    const f = scrubFrac(e);
    paintScrub(f);
    curTime.textContent = fmt(f * audio.duration);
  });
  function endScrub(e) {
    if (!scrubbing) return;
    scrubbing = false;
    scrub.classList.remove("dragging");
    seekTo(scrubFrac(e) * audio.duration);
  }
  scrub.addEventListener("pointerup", endScrub);
  scrub.addEventListener("pointercancel", () => { scrubbing = false; scrub.classList.remove("dragging"); });
  // Keyboard on the focused scrub: ←/→ 5 s.
  scrub.addEventListener("keydown", (e) => {
    if (!audio.duration || (e.key !== "ArrowLeft" && e.key !== "ArrowRight")) return;
    e.preventDefault();
    e.stopPropagation();
    seekTo(Math.min(audio.duration, audio.currentTime + (e.key === "ArrowRight" ? 5 : -5)));
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && editing && $("confirmSlot").hidden) { dismissEdit(); return; }
    if (e.key === "Escape" && albumEditing && $("confirmSlot").hidden) { dismissAlbum(); return; }
    if (e.key === "Escape" && app.classList.contains("immersive")) { DeckFX.setImmersive(false); return; }
    if (e.key === "Escape") {
      const anyOpen = upnext.classList.contains("expanded") || !menu.hidden;
      setUpNext(false); closeMenu();
      if (!anyOpen && isMobile()) closeDeck();
    }
    if (["INPUT", "TEXTAREA", "SELECT"].includes(e.target.tagName) || e.target.isContentEditable) return;
    if (e.metaKey || e.ctrlKey || e.altKey) return;   // leave browser shortcuts alone
    if (!$("confirmSlot").hidden) return;
    // A focused list row: Enter opens/plays it, ↑/↓ move between rows.
    if (e.target.matches && e.target.matches("li[tabindex]")) {
      if (e.key === "Enter") { e.preventDefault(); e.target.click(); return; }
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        let n = e.target;
        do { n = e.key === "ArrowDown" ? n.nextElementSibling : n.previousElementSibling; }
        while (n && !n.matches("li[tabindex]"));
        if (n) n.focus();
        return;
      }
    }
  });
  // Closing or backgrounding the page: send the playhead right away with a
  // beacon (a normal fetch would be cancelled, and savePlaystate debounces).
  function beaconPlaystate() {
    const cur = currentTrack();
    if (!cur || !navigator.sendBeacon) return;
    const send = (url, body) => navigator.sendBeacon(url,
      new Blob([JSON.stringify(body)], { type: "application/json" }));
    if (cur.kind === "episode") {
      send(`api/podcast/episodes/${cur.id}/progress`, { position: audio.currentTime || 0 });
      send("api/playstate", { context: "podcast", queue: queue.map((t) => t.id), index: qi });
    } else {
      send("api/playstate", {
        context: "music", queue: queue.map((t) => t.id), index: qi, position: audio.currentTime || 0,
      });
    }
  }
  window.addEventListener("pagehide", beaconPlaystate);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") beaconPlaystate();
  });

  // Keep the lock screen's position bar in sync (throttled).
  let lastPosState = 0;
  function updatePositionState() {
    if (!("mediaSession" in navigator) || !navigator.mediaSession.setPositionState || !audio.duration) return;
    const now = Date.now();
    if (now - lastPosState < 1000) return;
    lastPosState = now;
    try {
      navigator.mediaSession.setPositionState({
        duration: audio.duration, playbackRate: audio.playbackRate || 1,
        position: Math.min(audio.currentTime, audio.duration),
      });
    } catch (_) { /* ignore */ }
  }
  $("back15Btn").addEventListener("click", () => skipBy(-15));
  $("fwd30Btn").addEventListener("click", () => skipBy(30));
  $("speedBtn").addEventListener("click", cycleSpeed);

  // ---------- init ----------
  document.querySelectorAll(".ico[data-icon]").forEach((el) => { el.innerHTML = ICONS[el.dataset.icon] || ""; });
  if (mode === "music") setSlot("search");   // the shelf opens with its search showing (not focused: no keyboard)
  $("back15Btn").innerHTML = ICONS.back15;
  $("fwd30Btn").innerHTML = ICONS.fwd30;
  renderSpeed();
  $("navToggle").innerHTML = ICONS.library;
  $("prevBtn").innerHTML = ICONS.prev;
  paintPlay();
  $("nextBtn").innerHTML = ICONS.next;
  $("miniNext").innerHTML = ICONS.next;
  $("radioBtn").innerHTML = ICONS.radio;
  $("radioBtn").addEventListener("click", startRadio);
  $("upnextIco").innerHTML = ICONS.list;
  $("upnextCaret").innerHTML = ICONS.chevronUp;
  updateOrderBtn();
  updateEpFilterBtns();
  enableReorder($("trackList"), onTrackReorder);
  enableReorder($("queueList"), onQueueReorder);
  let lastNetToast = 0;
  window.addEventListener("unhandledrejection", (e) => {
    console.error(e.reason);
    // A request that never reached the server (offline, server restarting):
    // one calm note, not a toast per background save.
    if (e.reason instanceof TypeError && !e.reason.userMessage) {
      if (held || Date.now() - lastNetToast < 15000) return;
      lastNetToast = Date.now();
      toast("Can't reach Tapes right now. It'll catch up when the connection's back.");
      return;
    }
    toast(errText(e.reason, "Something went wrong — please try again."));
  });
  historyLive = true;
  (async () => {
    try {
      // The shelf and what was playing load side by side; the latter waits only for what's on the device.
      await Promise.all([loadShelf(), Offline.ready.then(restorePlaystate)]);
      updateUpNext();
      Offline.init().then(() => { if (Offline.count()) loadShelf(); });   // (the rows redraw through onChange)
      jget("api/downloads").then(handleJobs).catch(() => {});   // rips still running, or finished since last time
      // Fetch the big lists ahead, so even their first opening is from a copy.
      setTimeout(() => ["api/albums", "api/artists", `api/playlists/all/tracks?sort=${savedSort("all")}`]
        .forEach((u) => jget(u).catch(() => {})), 1500);
    } catch (e) {
      console.error(e);
      toast("Couldn't load your library.");
    }
  })();
})();

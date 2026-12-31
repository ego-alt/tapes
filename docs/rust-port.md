# The Rust port

Tapes rewritten in Rust, to the same behaviour, then made leaner. Work happens on the `rust` branch; `main` keeps deploying the Python app until the cutover, and Python's features are frozen meanwhile so nothing is written twice.

## Why

On the Pi (31 Dec 2026) Tapes sits at 95 MB, Situation's Rust binary at 36 MB. The port is the base for the efficiency work below; the server's language isn't what makes a stream feel fast, the bytes and round trips are, so those changes come straight after the cutover.

## What doesn't change

- Behaviour: every API response and every row written, as the Python app makes them.
- The home-stack contract: port 5003, `/healthz`, `instance/` as the data folder, `homestack.toml`, the proxy's user header.
- The database: the same `music.db` and schema at Alembic revision `f7c2a9d1e384`. Rust owns migrations after it.
- The front end: `static/` and `templates/index.html` (minijinja reads Jinja) as they are.
- The tools that do the heavy lifting, run as programs as now: ffmpeg, fpcalc, Deno.

## How it maps

| Python | Rust |
|---|---|
| Flask + gunicorn | axum + tokio, one binary; the rip queue, podcast refresh, loudness backfill, the model's retries and Spotify's wanted songs are tasks |
| Jinja | minijinja |
| SQLAlchemy + Alembic | rusqlite on the existing schema, pooled connections with cached statements; later migrations in the binary |
| yt-dlp (the Python package) | yt-dlp's standalone build for the Pi, pinned, run as a program behind the same home-network guard (a local proxy) |
| feedparser | quick-xml, reading RSS, Atom and RDF as feedparser does |
| mutagen | id3 for tags; `mp3.rs` reads length, bitrate and gapless figures from the first frame, as mutagen and `audio_analysis` do |
| Pillow | image |
| urllib, llm-caller | reqwest with rustls; the model over its Messages API, with llm-caller's timeouts and cool-off |
| `re` in the cleaning and album rules | fancy-regex, each pattern compiled once; checked against Python's answers on every title the tests know |
| server-sent events (rip progress) | a streamed body, the same events |

## Where it differs

On purpose, and small:

- Radio draws from its own seeded generator, so a day's radio is stable but not Python's sequence.
- A rip lands at the end of its tape (last position + 1, as adding a song does); Python used the tape's length, which could repeat a position after removals.
- A rip indexes only its own new file; Python rescanned the whole library each time.
- `tapes scan --prune` also clears the removed songs' places on tapes and their plays, as the trash purge does.
- Request bodies are capped at 512 MiB (Flask had no cap; axum's default of 2 MB would refuse a large export).
- `SPOTIFY_WANTED=0` switches the background search for wanted songs off, as the other background work can be.

## Parity

Python is the reference. `parity/dump.py` builds a fixed library (tracks with real tags, albums, artists, playlists, plays, podcasts with a local feed), freezes the clock, then plays a scripted session against the Python app: every GET route, and every write in a realistic order (make a tape, add, reorder, rename, delete and restore it; edit a track; record plays; save the play state; podcast progress). It records each request's status and body, and the database's rows after the session, in `parity/reference/`. The Rust binary replays the same script (`parity/replay.py`) and must match it exactly. `parity/compare.py` does the same against a copy of the Pi's database, read-only, before the cutover.

## Phases

0. **The references**: `parity/dump.py` and its output.
1. **Skeleton**: axum, `/healthz`, static files, the page, the manifest and service worker, signed-in user from the proxy header. Checked: identical bytes to Python's.
2. **The library, read**: tracks, albums, artists, tapes, search, because-you-played, plays summary, covers, streaming with ranges.
3. **The library, written**: tapes, track edits, trash and restore, plays, play state, keep playing and radio.
4. **Podcasts**: shows, episodes, feeds, progress, downloads.
5. **Rips and imports**: the rip queue with yt-dlp, its progress stream, tags, fingerprints, loudness analysis, art lookup, the model's clean-up, Spotify import.
6. **Shadow run, then cutover**: beside production on a copy of the database, compare, then one deploy. Rolling back is reverting that commit.

## After the cutover

In the order of what they're worth:

1. Rips keep YouTube's own Opus, with no MP3 step: better sound, about half the size.
2. nginx serves songs from disk on a signed link, with Rust out of the path, and every song and cover has an address that never changes, so browsers keep them for good.
3. The library lives on each device (phone and desktop) and syncs what changed; search runs there.
4. A capped offline cache, least recently played out first, filled from Up Next on Wi-Fi.
5. Covers made once in two WebP sizes.

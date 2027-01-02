# Tapes

A personal music and podcast player for the home stack, built around a cassette: each album or tape gets its own printed label, the reels wind as it plays and a VU needle follows the music.

![The deck](images/tapes-deck.jpg)

![Library, deck, full screen and full screen with the library](images/tapes-phone.jpg)

## What it does

- **On the phone**: a mini player; tap it and the deck slides up, the tape as wide as the screen with its keys and Up Next under it. Tap to play or pause, swipe for next or previous, hold a side to rewind or fast-forward, swipe up for Up Next, down to put it back, shake to shuffle.
- **Plays** gapless, at one loudness (EBU R128). When a list runs out, related songs follow; radio on an artist or album keeps to it.
- **Rips** any link to MP3 (`yt-dlp`, `ffmpeg`); a playlist link becomes a tape. Duplicates are caught by URL and fingerprint. Each is named (by rules, then the stack's model) and placed on its album by MusicBrainz, which also gives the cover.
- **Podcasts** from RSS feeds and YouTube channels, checked every six hours.
- **Offline**: keep a tape, song or episode on the device; the next songs in the queue come down ahead of time.
- Deletes wait 30 days in the trash. Eight label designs; an album always gets the same one.

## Run it

```sh
cd rust
cargo build --release
target/release/tapes scan [--full] [--prune]
target/release/tapes serve --port 5003
```

Run from the repo's root (it serves `static/` and `templates/`), or set `TAPES_ROOT`. Ripping needs `yt-dlp`, `ffmpeg` and `deno`; duplicate detection `fpcalc`. Without the stack's sign-in a local user is used. Also `tapes purge-trash [--days 30]` and `tapes healthcheck`. Checks: `cargo test` (type sizes included) and `cargo clippy` in `rust/`.

| Setting | Does |
|---|---|
| `MUSIC_DIR` | Where the MP3s live (default `./music`), filed as `Artist/Album/NN Title.mp3` |
| `LLM_BASE_URL`, `LLM_API_KEY`, `LLM_MODEL` | The model for titles and artists; without all three, rules only |
| `TAPES_ADMINS` | Who may delete songs and rename artists library-wide |
| `MUSICBRAINZ_CONTACT` | Contact for MusicBrainz's user-agent policy |
| `ART_LOOKUP`, `FINGERPRINT_DEDUP`, `AUDIO_ANALYSIS`, `PODCAST_AUTO_REFRESH` | `0` turns that background pass off |

Served at `/music/` behind the [dashboard](../dashboard)'s nginx. Commits to `main` that pass CI deploy to the Pi. To install on a phone, open `https://raspberrypi.tail4dd650.ts.net:8443/music/` and choose Install.

## How it works

One Rust binary (`rust/src/`) serves the page, API and files and runs the background work; the page is plain JavaScript (`static/`, `templates/index.html`). `server/` has the routes; `db.rs` and `library.rs` the SQLite (`instance/music.db`, schema in `schema.sql`); `jobs.rs` the rip queue, behind a local proxy that refuses the home network; `metadata.rs` what a song is called and where it belongs, with `cleaning.rs`, `correct.rs`, `albums.rs` and `art.rs`; `podcasts.rs`, `feeds.rs` the shows; `audio.rs`, `mp3.rs` loudness and gapless figures.

`plays` holds every listen, Tapes' own and an imported Spotify history. Only plays linked to a library song (`track_id`) count.

Nothing waits on the network that doesn't have to:

- **The first screen** comes inside the page: the shelf, the suggestions, what was playing and the downloads, in one reply. The page opens from the device's copy at once (`sw.js`), then asks `/api/start` what has changed. The shortlist's ranking is kept in `history` and made again when plays are linked (`linking.rs`).
- **Songs** come from nginx, from disk, on links Tapes signs (`links.rs`), kept by the browser for good. **Covers** are named by their hash. **Lists** are asked for as the finger lands on a row, carry ETags and outlast updates, and the service worker falls back to its copy after three seconds.
- **Motion** is only ever a transform or opacity on a layer of its own, and nothing waits for it to finish: a list is a tray that slides up from its row, a drawer's contents slide out of their seam (`player.js`).
- **Downloads resume** (`resume.js`), and the next three songs in the queue are fetched ahead (`offline.js`).
- **Gapless**: one MediaSource stream, trimmed by encoder delay and padding (`deck-audio.js`). A jump past what's loaded asks where that frame starts (`/api/tracks/<id>/seek`) and streams on from there.

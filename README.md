# Tapes

A personal music and podcast player for the home stack, built around a cassette: each album or tape gets its own printed label with the song written on it in ballpoint, the reels wind as it plays and a VU needle follows the music.

![The deck](images/tapes-deck.jpg)

## On the phone

Install it from the browser. A mini player keeps what's playing in reach. Tap it and the tape lifts out and turns on its side to fill the screen, like holding a cassette. On a computer, or a phone turned sideways, tap the tape for it alone, full screen.

![Library, deck, full screen and full screen with the library](images/tapes-phone.jpg)

| Held, or full screen | Does |
|---|---|
| Tap it | Play or pause |
| Swipe left or right | Next or previous |
| Hold a side | Rewind or fast-forward |
| Swipe up | Up Next |
| Swipe down | Put it back (held), or the library beside it |
| Shake the phone | Shuffle |

## Labels

Eight designs in one palette of red, orange, mustard and brown on cream. An album or tape always gets the same one.

![The label designs](images/tapes-labels.jpg)

## What it does

- **Plays**: gapless, at one loudness (EBU R128, album gain in order). One toggle for the order: in order, shuffle, repeat all, repeat one. Up Next can be reordered, and the queue resumes across devices.
- **Keeps playing**: when a list runs out, related songs follow on side B. Radio on an artist or album keeps to it; the shelf suggests from your last fortnight.
- **Searches** songs, albums, artists, shows and episodes at once, forgiving typos.
- **Rips** any link to MP3 (`yt-dlp`, `ffmpeg`); a playlist link becomes a tape. Duplicates are caught by URL and by fingerprint.
- **Cleans tags** by rules, then by the stack's model ([llm-caller](https://github.com/ego-alt/llm-caller)), retrying in the background when it's away. Covers come from MusicBrainz.
- **Imports Spotify**: + → From Spotify takes the export. Playlists become tapes, missing songs are ripped into place, and history becomes plays.
- **Podcasts**: RSS feeds and YouTube channels, checked every six hours.
- **Offline**: keep a tape, song or episode on a device and it plays without a connection. The next few songs in the queue come down ahead of time, and a dropped download picks up where it stopped.
- **Undo**: deletes wait 30 days in the trash.

## Run it

```sh
cd rust
cargo build --release
target/release/tapes scan
target/release/tapes serve --port 5003
```

Run from the repo's root folder (it serves `static/` and `templates/` from there), or set `TAPES_ROOT`. Ripping needs `yt-dlp`, `ffmpeg` and `deno`, duplicate detection `fpcalc` (`libchromaprint-tools`). Without the stack's sign-in a local user is used. Checks: `cargo test`, `cargo clippy`. How it fits together: [docs/architecture.md](docs/architecture.md).

| Setting | Does |
|---|---|
| `MUSIC_DIR` | Where the MP3s live (default `./music`) |
| `LLM_BASE_URL`, `LLM_API_KEY`, `LLM_MODEL` | The model for tag cleaning; without all three, rules only |
| `TAPES_ADMINS` | Who may delete songs and rename artists library-wide |
| `MUSICBRAINZ_CONTACT` | Contact for MusicBrainz's user-agent policy |
| `ART_LOOKUP`, `FINGERPRINT_DEDUP`, `AUDIO_ANALYSIS`, `PODCAST_AUTO_REFRESH`, `SPOTIFY_WANTED` | `0` turns that background pass off |

## Commands

```sh
tapes scan [--full] [--prune]          # index MUSIC_DIR
tapes purge-trash [--days 30]
tapes healthcheck
```

Rips are filed as `Artist/Album/NN Title.mp3`.

## Home stack

Served at `/music/` behind the [dashboard](../dashboard)'s nginx, which signs people in and sends the songs from disk on links Tapes signs; see `homestack.toml`. Commits to `main` that pass CI deploy to the Pi, as the image CI built. To install on a phone, open `https://raspberrypi.tail4dd650.ts.net:8443/music/` and choose Install.

Planned work is in 大鵰's tickets (repo `tapes`).

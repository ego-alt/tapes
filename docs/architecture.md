# How Tapes works

One Rust binary (`rust/`) serves the page, the API and the files, and runs the background work as tasks. The page is plain JavaScript (`static/`, `templates/index.html`).

## The server

| Part | What it does |
|---|---|
| `server/` | axum routes; the user comes from the stack's proxy header, or a local user on its own |
| `db.rs`, `library.rs` | SQLite (`instance/music.db`), pooled connections with cached statements |
| `jobs.rs` | the rip queue: yt-dlp (the standalone build) behind a local proxy that refuses the home network, then tags, art, fingerprints and loudness |
| `cleaning.rs`, `albums.rs`, `correct.rs` | tag clean-up: the rules first, then the stack's model where it's sure |
| `podcasts.rs`, `feeds.rs` | shows from RSS, Atom or YouTube, refreshed every six hours |
| `audio.rs`, `mp3.rs` | loudness (EBU R128 by ffmpeg) and gapless figures, written as ReplayGain tags |

The schema is `schema.sql`, made on first start where it isn't there yet. A schema change goes into the binary.

`plays` holds every listen: Tapes' own, and the history from before it (a Spotify export, brought in by a script outside the app). A play links to its song in the library (`track_id`); one without (a song not in the library, or no longer, an episode) names what was played itself, and the app leaves it out. A song purged from the trash leaves its plays behind as history.

## Playing

The aim is that nothing waits on the network that doesn't have to.

- **Songs** are sent by nginx from disk on a link Tapes signs (`/music/files/music/<file>?v=&s=`, `links.rs`, the dashboard's signed files), with no sign-in round trip. A link names its file's version, so the browser keeps the file for good. `/stream/<id>` redirects to it; Tapes answers the same links itself when it runs without nginx.
- **Covers** are named by their hash (`/music/covers/<hash>`, or `/small` at 160 px for list rows), kept for good by the browser and the service worker.
- **Lists** carry an ETag, so the page gets an empty 304 when nothing changed. The service worker shows the last copy when the network fails, or takes more than three seconds.
- **Downloads resume**: a dropped connection asks again for the rest (`resume.js`), for the gapless player and the device cache alike.
- **Ahead of time**: the next three songs in the queue come down to the device (`offline.js`), so a patch with no signal plays on. The 40 queued most recently are kept, besides what you keep on purpose; none come with data saver on.
- **Gapless**: songs play as one MediaSource stream, trimmed by their encoder delay and padding, each at one loudness (`deck-audio.js`).
- **Jumps**: a jump past what has loaded asks where that moment's frame starts (`/api/tracks/<id>/seek`, `mp3::frame_at`, which reads only frame headers) and streams on from there, still gapless; a stretch skipped over is fetched when playing reaches it.

## Checks

`cargo test` (the stylesheets' type sizes among them) and `cargo clippy` in `rust/`; CI runs them, checks the page's scripts parse, then builds the image for the Pi.

"""The scripted session the parity references record (parity/dump.py) and the Rust
binary replays: every read, then the writes in the order a person makes them, with
reads between so each write's effect is in the record. Ids follow parity/seed.py:
songs 1-20, tapes 1-3 (Late night, Run, Empty), show 1 with episodes 1-4, loose
episode 5."""


def get(path, **kw):
    return {"method": "GET", "path": path, **kw}


def send(method, path, body=None, **kw):
    return {"method": method, "path": path, "json": body, **kw}


def upload(method, path, raw):
    """A request whose body is a file (raw names one parity/dump.py makes)."""
    return {"method": method, "path": path, "raw": raw}


SHELF = [get("/api/playlists"), get("/api/because", loose=True)]
LISTS = [get(f"/api/playlists/{k}/tracks{q}") for k in ("all", "singles", "1", "2", "3")
         for q in ("", "?sort=title", "?sort=artist", "?sort=added", "?sort=plays", "?limit=3")]

READS = [
    get("/healthz"),
    get("/"),
    get("/manifest.webmanifest"),
    get("/sw.js"),
    get("/favicon.ico"),
    get("/static/js/player.js"),
    get("/static/css/tokens.css"),
    *SHELF,
    *LISTS,
    get("/api/playlists/99/tracks"),
    get("/api/albums"),
    get("/api/albums/tracks?album=An%20Awesome%20Wave"),
    get("/api/albums/tracks?album=21"),
    get("/api/albums/tracks?album=Nothing"),
    get("/api/artists"),
    get("/api/artists/tracks?artist=Bon%20Iver"),
    get("/api/artists/tracks?artist=%E9%99%B3%E5%A5%95%E8%BF%85"),
    get("/api/artists/rename-preview?old=alt-J&new=Alt-J"),
    get("/api/artists/rename-preview?old=Adele&new=Bon%20Iver"),
    get("/api/tracks?q=night"),
    get("/api/tracks?q=bon&sort=title&limit=2"),
    get("/api/tracks?q="),
    get("/api/search?q=bon"),
    get("/api/search?q=awesome&kind=albums"),
    get("/api/search?q=tape&kind=podcasts"),
    get("/api/search?q=e&offset=2"),
    get("/api/plays/summary?from=2026-11-01&to=2026-12-01"),
    get("/api/plays/summary?from=2026-11-25&to=2026-12-01&tz=Asia/Hong_Kong"),
    get("/api/plays/summary?from=bad&to=2026-12-01"),
    get("/api/playstate"),
    get("/api/playstate?context=podcast"),
    get("/api/downloads"),
    get("/api/podcast/shows"),
    get("/api/podcast/shows/1/episodes"),
    get("/api/podcast/shows/9/episodes"),
    get("/api/podcast/episodes/loose"),
    get("/api/spotify"),
    get("/api/metadata/enrich"),
    get("/cover/1"),
    get("/cover/999"),
    get("/stream/1"),
    get("/stream/1", send_headers={"Range": "bytes=0-99"}),
    get("/stream/1", send_headers={"Range": "bytes=2000-"}),
    get("/stream/999"),
    get("/cassette/1/label"),
    get("/cassette/1/bad-key"),
    get("/podcast/cover/show/1"),
    get("/podcast/cover/episode/1"),
]

WRITES = [
    send("POST", "/api/playlists", {"name": "Road trip"}),
    send("POST", "/api/playlists", {"name": "road TRIP"}),
    send("POST", "/api/playlists", {"name": "  "}),
    send("POST", "/api/playlists/4/tracks", {"track_id": 9}),
    send("POST", "/api/playlists/4/tracks", {"track_id": 9}),
    send("POST", "/api/playlists/4/tracks", {"track_id": 2}),
    send("POST", "/api/playlists/4/tracks", {"track_id": 14}),
    send("POST", "/api/playlists/4/tracks", {"track_id": 999}),
    send("PUT", "/api/playlists/4/order", {"track_ids": [14, 9, 2]}),
    get("/api/playlists/4/tracks"),
    send("PATCH", "/api/playlists/4", {"name": "Road trip 2"}),
    send("PATCH", "/api/playlists/4", {"name": "Run"}),
    send("DELETE", "/api/playlists/4/tracks/9"),
    get("/api/playlists/4/tracks"),
    send("DELETE", "/api/playlists/3"),
    get("/api/playlists"),
    send("POST", "/api/playlists/3/restore"),
    send("POST", "/api/playlists/3/restore"),
    get("/api/playlists"),
    send("PATCH", "/api/tracks/18", {"title": "Wicked Game", "artist": "Jack & Daisy", "year": "2019",
                                     "genre": "Acoustic", "track_no": ""}),
    send("PATCH", "/api/tracks/18", {"title": ""}),
    send("PATCH", "/api/tracks/18", {"year": "1800"}),
    send("PATCH", "/api/tracks/18", {"track_no": "x"}),
    send("PATCH", "/api/tracks/20", {"album": "Demos", "track_no": 2}),
    get("/api/albums"),
    send("DELETE", "/api/tracks/19"),
    get("/api/playlists/all/tracks"),
    send("POST", "/api/tracks/19/restore"),
    send("POST", "/api/tracks/19/restore"),
    send("PATCH", "/api/artists", {"old": "alt-J", "new": "Alt-J"}),
    get("/api/artists"),
    send("PATCH", "/api/tracks/artist", {"track_ids": [1, 2, 3, 4], "artist": "alt-J"}),
    send("PATCH", "/api/albums", {"album": "21", "name": "Twenty-One"}),
    send("PATCH", "/api/albums", {"album": "Twenty-One", "artist": "ADELE"}),
    get("/api/albums"),
    send("POST", "/api/plays", {"track_id": 6}),
    send("POST", "/api/plays", {"track_id": 6}),
    send("POST", "/api/plays", {}),
    get("/api/plays/summary?from=2026-11-01&to=2026-12-01"),
    *SHELF,
    send("PUT", "/api/playstate", {"context": "music", "queue": [3, 5, 9], "index": 1, "position": 42.5}),
    get("/api/playstate"),
    send("PUT", "/api/playstate", {"context": "podcast", "queue": [3, 1], "index": 0, "position": 10}),
    get("/api/playstate?context=podcast"),
    send("POST", "/api/keep-playing", {"seed": [5, 7], "exclude": [5, 7, 9]}, loose=True),
    send("POST", "/api/keep-playing", {"seed": [], "exclude": []}, loose=True),
    upload("PUT", "/cassette/2/abc123", "png"),
    upload("PUT", "/cassette/2/abc123", "junk"),
    upload("PUT", "/cassette/999/abc123", "png"),
    get("/cassette/2/abc123", image=True),
    upload("PUT", "/cassette/2/def456", "png"),
    get("/cassette/2/abc123"),
    send("POST", "/api/podcast/shows", {"name": "Mine"}),
    send("POST", "/api/podcast/shows", {"name": "mine"}),
    send("POST", "/api/podcast/shows", {"name": ""}),
    send("POST", "/api/podcast/episodes/5/assign", {"show_id": 2}),
    get("/api/podcast/episodes/loose"),
    send("PUT", "/api/podcast/episodes/3/progress", {"position": 600.5}),
    send("POST", "/api/podcast/episodes/2/played", {"played": True}),
    send("POST", "/api/podcast/episodes/4/hide"),
    get("/api/podcast/shows/1/episodes"),
    send("POST", "/api/podcast/episodes/4/unhide"),
    send("POST", "/api/podcast/episodes/99/hide"),
    get("/api/podcast/shows"),
    send("DELETE", "/api/podcast/shows/2"),
    get("/api/podcast/shows"),
    send("DELETE", "/api/downloads/99"),
    get("/api/playlists/all/tracks?sort=plays"),
]

STEPS = READS + WRITES

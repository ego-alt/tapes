"""Compare two running Tapes servers on the same library, read-only: every page and list a
user sees, asked of both, status and body side by side.

Run where both answer (on the Pi, production and the shadow on a copy of its database):
    python3 parity/compare.py http://PROD:5003 http://SHADOW:5003 USERNAME
The proxy's secret comes from INTERNAL_AUTH_SECRET in the environment. Standard library
only, so it runs on the Pi without the app's packages.
"""

import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request


def fetch(base, path, user, extra=None):
    req = urllib.request.Request(base + path, headers={
        "X-Forwarded-User": user,
        "X-Internal-Auth": os.environ.get("INTERNAL_AUTH_SECRET", ""),
        "Accept-Encoding": "identity",
        **(extra or {}),
    })
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return r.status, r.headers.get("Content-Type", ""), r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.headers.get("Content-Type", ""), e.read()


def paths(base, user):
    q = urllib.parse.quote
    out = ["/healthz", "/", "/manifest.webmanifest", "/sw.js", "/api/playlists", "/api/because",
           "/api/albums", "/api/artists", "/api/playstate", "/api/playstate?context=podcast",
           "/api/podcast/shows", "/api/podcast/episodes/loose", "/api/spotify", "/api/metadata/enrich",
           "/api/tracks?q=", "/api/tracks?q=love", "/api/search?q=the", "/api/search?q=a&kind=albums",
           "/api/search?q=a&kind=podcasts", "/api/plays/summary?from=2026-01-01&to=2026-12-31",
           "/api/playlists/all/tracks", "/api/playlists/singles/tracks"]
    tapes = json.loads(fetch(base, "/api/playlists", user)[2])
    keys = [t["key"] for t in (tapes if isinstance(tapes, list) else tapes.get("playlists", []))]
    out += [f"/api/playlists/{k}/tracks" for k in keys]
    out += [f"/cassette/{k}/label" for k in keys if str(k).isdigit()]
    albums = json.loads(fetch(base, "/api/albums", user)[2])
    out += [f"/api/albums/tracks?album={q(a['album'])}" for a in albums[:40] if a.get("album")]
    artists = json.loads(fetch(base, "/api/artists", user)[2])
    out += [f"/api/artists/tracks?artist={q(a['artist'])}" for a in artists[:40] if a.get("artist")]
    shows = json.loads(fetch(base, "/api/podcast/shows", user)[2])
    out += [f"/api/podcast/shows/{s['id']}/episodes" for s in shows]
    out += [f"/podcast/cover/show/{s['id']}" for s in shows]
    songs = json.loads(fetch(base, "/api/playlists/all/tracks", user)[2])
    songs = songs if isinstance(songs, list) else songs.get("tracks", [])
    for s in songs[:15]:
        out += [f"/cover/{s['id']}", f"/stream/{s['id']}"]
    return out, [s["id"] for s in songs[:5]]


def main():
    prod, shadow, user = sys.argv[1:4]
    todo, ids = paths(prod, user)
    ranged = [(f"/stream/{i}", {"Range": r}) for i in ids for r in ("bytes=0-99", "bytes=5000-")]
    same = differ = 0
    for path, extra in [(p, None) for p in todo] + ranged:
        a, b = fetch(prod, path, user, extra), fetch(shadow, path, user, extra)
        if a == b:
            same += 1
            continue
        differ += 1
        print(f"DIFFERS {path} {extra or ''}: {a[0]} {a[1]} {len(a[2])}B vs {b[0]} {b[1]} {len(b[2])}B")
        if len(a[2]) < 4000 and len(b[2]) < 4000:
            print("  prod:  ", a[2][:600])
            print("  shadow:", b[2][:600])
    print(f"{same} match, {differ} differ")


if __name__ == "__main__":
    main()

"""Record the Python cleaning and album rules' answers on every title the tests know, for
the Rust port's tests to match (parity/reference/cleaning.json and albums.json)."""
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tests"))

import test_albums  # noqa: E402
from test_cleaning import CASES, REAL  # noqa: E402

from albums import album_from_playlist, is_album_order, parse_playlist_title  # noqa: E402
from cleaning import clean_meta, clean_title  # noqa: E402

cases = [(c["title"], c["channel"], list(c["known"])) for c in REAL]
cases += [(title, channel, list(known)) for title, channel, known, _ in CASES]
out = [{"title": t, "channel": ch, "known": known, "meta": list(clean_meta(t, ch, known)), "clean": clean_title(t)}
       for t, ch, known in cases]
(ROOT / "parity" / "reference" / "cleaning.json").write_text(json.dumps(out, ensure_ascii=False, indent=1) + "\n")
print(f"{len(out)} titles -> parity/reference/cleaning.json")

playlists = [(c["playlist"], c["artist"]) for c in test_albums.REAL]
playlists += [({"id": pid, "title": title, "owner": owner}, artist)
              for title, owner, pid, artist, _ in test_albums.CASES]
albums = []
for ctx, artist in playlists:
    album = album_from_playlist(ctx, artist)
    parsed = list(parse_playlist_title(ctx["title"], artist))
    albums.append({"playlist": ctx, "artist": artist, "album": album, "parsed": parsed,
                   "in_order": is_album_order(ctx, artist, album)})
(ROOT / "parity" / "reference" / "albums.json").write_text(json.dumps(albums, ensure_ascii=False, indent=1) + "\n")
print(f"{len(albums)} playlists -> parity/reference/albums.json")

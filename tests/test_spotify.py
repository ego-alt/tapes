"""Importing a Spotify export: songs match the library after a rip's cleaning,
playlists fill tapes in Spotify's order, what's missing is wanted and ripped a
couple at a time, history becomes plays, and a second import merges."""
import io
import json
import zipfile

import spotify
from models import DownloadJob, Play, PlaylistTrack, SpotifyList, SpotifySong, User, db

PLAYLISTS = {"playlists": [
    {"name": "Late drives", "items": [
        {"track": {"trackName": "Nights", "artistName": "Frank Ocean", "albumName": "Blonde"}},
        {"track": {"trackName": "Pink + White - Remastered", "artistName": "Frank Ocean", "albumName": "Blonde"}},
        {"track": {"trackName": "Delila", "artistName": "Fred again..", "albumName": "Actual Life 3"}},
        {"track": {"trackName": "Solo", "artistName": "Frank Ocean", "albumName": "Blonde"}},
        {"episode": {"episodeName": "Not a song"}},
    ]},
]}
LIBRARY = {"tracks": [{"artist": "SZA", "album": "SOS", "track": "Kill Bill (feat. Nobody)"}]}
HISTORY = [
    {"endTime": "2026-12-01 21:04", "artistName": "Frank Ocean", "trackName": "Nights", "msPlayed": 200000},
    {"ts": "2026-12-02T08:00:00Z", "master_metadata_track_name": "Kill Bill",
     "master_metadata_album_artist_name": "SZA", "ms_played": 150000},
    {"endTime": "2026-12-03 10:00", "artistName": "Frank Ocean", "trackName": "Nights", "msPlayed": 4000},
]


def _zip(**files):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, doc in files.items():
            z.writestr(f"Spotify Account Data/{name}.json", json.dumps(doc))
    return buf.getvalue()


def _setup(client, add_track, monkeypatch):
    client.get("/")
    nights = add_track(title="Nights", artist="Frank Ocean", album="Blonde")
    pink = add_track(title="Pink + White", artist="Frank Ocean", album="Blonde")
    delilah = add_track(title="Delilah (pull me out of this)", artist="Fred again..")
    kill = add_track(title="Kill Bill", artist="SZA", album="SOS")
    searched, queued = [], []
    monkeypatch.setattr(spotify.youtube, "search", lambda q, limit: searched.append(q) or [
        {"url": f"https://www.youtube.com/watch?v={len(searched)}", "channel": "Frank Ocean - Topic"}])
    monkeypatch.setattr(spotify, "enqueue", queued.append)
    return User.query.one().id, (nights, pink, delilah, kill), searched, queued


def _import(client, data):
    """Import, then the background pass, then what the import view shows."""
    res = client.post("/api/spotify", data={"file": (io.BytesIO(data), "my_spotify_data.zip")},
                      content_type="multipart/form-data")
    if res.status_code != 200:
        return res
    spotify.wanted_pass()
    return client.get("/api/spotify")


def test_songs_match_after_cleaning_and_fill_tapes_in_order(client, add_track, monkeypatch):
    uid, (nights, pink, delilah, kill), searched, queued = _setup(client, add_track, monkeypatch)
    res = _import(client, _zip(Playlist1=PLAYLISTS, YourLibrary=LIBRARY, StreamingHistory_music_0=HISTORY))
    assert res.status_code == 200
    got = res.get_json()
    assert got["songs"] == 5 and len(got["matched"]) == 4
    assert {(t["name"], t["found"], t["total"]) for t in got["tapes"]} == {("Late drives", 3, 4), ("Liked Songs", 1, 1)}
    tape = SpotifyList.query.filter_by(name="Late drives").one().playlist_id
    order = [pt.track_id for pt in PlaylistTrack.query.filter_by(playlist_id=tape).order_by(PlaylistTrack.position)]
    assert order == [nights.id, pink.id, delilah.id]
    assert searched == ["Frank Ocean Solo"] and len(queued) == 1
    assert got["wanted"] == [{"artist": "Frank Ocean", "title": "Solo", "status": "ripping"}]
    assert {(p.track_id, p.played_at.day) for p in Play.query.filter_by(user_id=uid)} == {(nights.id, 1), (kill.id, 2)}


def test_a_ripped_song_joins_its_tape_in_its_place(client, add_track, monkeypatch):
    uid, tracks, searched, queued = _setup(client, add_track, monkeypatch)
    playlists = json.loads(json.dumps(PLAYLISTS))
    items = playlists["playlists"][0]["items"]
    items.insert(0, items.pop(3))
    _import(client, _zip(Playlist1=playlists))
    nights = tracks[0]
    solo = add_track(title="Solo", artist="Frank Ocean")
    job = db.session.get(DownloadJob, queued[0])
    job.status, job.track_id = "done", solo.id
    db.session.commit()
    spotify.wanted_pass()
    tape = SpotifyList.query.filter_by(name="Late drives").one().playlist_id
    order = [pt.track_id for pt in PlaylistTrack.query.filter_by(playlist_id=tape).order_by(PlaylistTrack.position)]
    assert order[:2] == [solo.id, nights.id] and len(order) == 4
    assert client.get("/api/spotify").get_json()["wanted"] == []


def test_a_second_import_merges_without_doubling(client, add_track, monkeypatch):
    uid, tracks, searched, queued = _setup(client, add_track, monkeypatch)
    export = _zip(Playlist1=PLAYLISTS, StreamingHistory_music_0=HISTORY)
    _import(client, export)
    _import(client, export)
    assert SpotifyList.query.count() == 1 and SpotifySong.query.count() == 4
    assert Play.query.filter_by(user_id=uid).count() == 2
    assert len(queued) == 1


def test_youtube_with_nothing_marks_the_song_not_found(client, add_track, monkeypatch):
    _setup(client, add_track, monkeypatch)
    monkeypatch.setattr(spotify.youtube, "search", lambda q, limit: [])
    got = _import(client, _zip(Playlist1=PLAYLISTS)).get_json()
    assert got["wanted"] == [{"artist": "Frank Ocean", "title": "Solo", "status": "not found"}]


def test_something_else_is_refused(client, add_track, monkeypatch):
    _setup(client, add_track, monkeypatch)
    res = _import(client, json.dumps({"hello": "world"}).encode())
    assert res.status_code == 400 and "Spotify export" in res.get_json()["error"]
    assert client.post("/api/spotify").status_code == 400

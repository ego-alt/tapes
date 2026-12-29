"""A real Singles shelf, album editing, and the model's pass asked again in the
background for rips it missed."""
import io
import pathlib

from mutagen.easyid3 import EasyID3
from PIL import Image

from models import Track, db


def _shelf(client):
    return {s["key"]: s for s in client.get("/api/playlists").get_json()}


def test_singles_need_an_artist(client, add_track):
    add_track(title="Real single", artist="A", album=None, has_cover=True)
    add_track(title="Mystery file", artist=None, album=None, has_cover=True)
    titles = [r["title"] for r in client.get("/api/playlists/singles/tracks").get_json()]
    assert titles == ["Real single"]
    assert _shelf(client)["singles"]["count"] == 1


def test_album_rename_and_artist(app, client, add_track):
    a = add_track(title="One", artist="A", album="Old Name", track_no=1)
    b = add_track(title="Two", artist="B", album="Old Name", track_no=2)
    r = client.patch("/api/albums", json={"album": "Old Name", "name": "New Name", "artist": "The Band"})
    assert r.status_code == 200 and r.get_json() == {"album": "New Name", "updated": 2}
    for t in (a, b):
        row = db.session.get(Track, t.id)
        assert (row.album, row.artist) == ("New Name", "The Band")
        tags = EasyID3(str(pathlib.Path(app.config["MUSIC_DIR"]) / t.file_path))
        assert tags["album"] == ["New Name"] and tags["artist"] == ["The Band"]
        assert row.track_no in (1, 2)


def test_album_cover_upload(app, client, add_track):
    t = add_track(title="One", artist="A", album="Covered")
    buf = io.BytesIO()
    Image.new("RGB", (600, 600), (200, 80, 20)).save(buf, "PNG")
    r = client.post("/api/albums/cover", data={"album": "Covered", "cover": (io.BytesIO(buf.getvalue()), "c.png")},
                    content_type="multipart/form-data")
    assert r.status_code == 200, r.get_json()
    assert db.session.get(Track, t.id).has_cover is True
    assert client.get(f"/cover/{t.id}").status_code == 200


def _model(monkeypatch, answering):
    """The model, faked: answering, or not; returns the tracks it was asked about."""
    import llm_caller

    import llm_cleaning
    asked = []

    def correct_track(meta):
        asked.append(meta["title"])
        if not answering():
            raise llm_caller.Unreachable("the mini is off")
        return {
            "title": meta["title"].upper(),
            "artist": "The Reels",
            "confidence": "high",
            "album": None,
            "track_no": None,
        }

    monkeypatch.setattr(llm_caller, "available", answering)
    monkeypatch.setattr(llm_cleaning, "correct_track", correct_track)
    return asked


def test_missed_rips_are_asked_about_again_oldest_first(app, add_track, monkeypatch):
    import metadata_ops
    asked = _model(monkeypatch, lambda: True)
    first = add_track(title="warm static", artist=None, needs_llm=True)
    add_track(title="fine already", artist="A")
    second = add_track(title="low tide", artist=None, needs_llm=True)
    assert metadata_ops.retry_missed(app) == 2
    assert asked == ["warm static", "low tide"]
    for t in (first, second):
        row = db.session.get(Track, t.id)
        assert row.needs_llm is False and row.artist == "The Reels" and row.title == t.title.upper()


def test_the_retry_waits_while_the_model_isnt_answering(app, add_track, monkeypatch):
    import metadata_ops
    up = {"now": False}
    asked = _model(monkeypatch, lambda: up["now"])
    t = add_track(title="warm static", artist=None, needs_llm=True)
    assert metadata_ops.retry_missed(app) == 0 and asked == []
    assert db.session.get(Track, t.id).needs_llm is True, "still marked for the next round"
    up["now"] = True
    assert metadata_ops.retry_missed(app) == 1
    assert db.session.get(Track, t.id).needs_llm is False


def test_the_old_tidy_route_and_list_are_gone(client, add_track):
    add_track(title="No artist", artist=None, needs_llm=True)
    assert client.post("/api/tracks/tidy", json={"track_ids": [1]}).status_code in (404, 405)
    assert "tidy" not in _shelf(client)

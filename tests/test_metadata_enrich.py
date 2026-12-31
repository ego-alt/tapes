"""The library metadata pass: file tags repair the rows, MusicBrainz fills the
year, the model fills what's left, artist spellings snap onto one name, and the
app can start the pass and watch its progress."""
import pathlib

import llm_caller
from mutagen.easyid3 import EasyID3
from mutagen.id3 import ID3, TCON, TDRC, TPOS

import art
import llm_cleaning
import metadata_ops
from models import Track, db

FIXTURE = pathlib.Path(__file__).parent / "fixtures" / "tone-1s.mp3"


def _real_file(app, track):
    path = pathlib.Path(app.config["MUSIC_DIR"]) / track.file_path
    path.write_bytes(FIXTURE.read_bytes())
    return path


def _retag(app, track, **frames):
    path = _real_file(app, track)
    tags = ID3(path)
    for frame in frames.values():
        tags.add(frame)
    tags.save(path)
    return path


def test_file_tags_repair_the_rows(app, add_track):
    t = add_track(title="One", artist="A")
    _retag(app, t, tdrc=TDRC(encoding=3, text="2005"), tpos=TPOS(encoding=3, text="2/3"),
           tcon=TCON(encoding=3, text="Pop"))
    metadata_ops._fill_missing(app)
    row = db.session.get(Track, t.id)
    assert (row.year, row.disc_no, row.genre) == (2005, 2, "Pop")


def test_musicbrainz_fills_the_year(app, add_track, monkeypatch):
    t = add_track(title="One", artist="A", album="Al")
    monkeypatch.setattr(art, "_search_releases", lambda artist, album: [{"date": "2005-09-27"}])
    app.config["ART_LOOKUP"] = True
    metadata_ops._fill_missing(app)
    assert db.session.get(Track, t.id).year == 2005


def test_the_model_fills_what_is_left_and_never_overwrites(app, add_track, monkeypatch):
    t = add_track(title="One", artist="A", year=1999)
    monkeypatch.setattr(llm_caller, "available", lambda: True)
    monkeypatch.setattr(llm_cleaning, "correct_track", lambda meta: {
        "album": "Al", "year": 2005, "genre": "Pop", "disc_no": 2, "track_no": 1})
    metadata_ops._fill_missing(app)
    row = db.session.get(Track, t.id)
    assert (row.year, row.genre, row.album, row.disc_no) == (1999, "Pop", "Al", 2)


def test_artist_spellings_snap_onto_the_first_seen_one(app, add_track):
    first = add_track(title="One", artist="adele")
    second = add_track(title="Two", artist="Adele")
    _real_file(app, first)
    _real_file(app, second)
    changed = metadata_ops._reconcile_artists(app)
    assert changed == 1
    assert db.session.get(Track, second.id).artist == "adele"
    tags = EasyID3(str(pathlib.Path(app.config["MUSIC_DIR"]) / second.file_path))
    assert tags["artist"] == ["adele"]


def test_the_app_shows_progress_and_starts_the_pass(app, client, monkeypatch):
    monkeypatch.setattr(metadata_ops, "_enrich_state", {"running": False, "done": 0, "total": 0})
    started = []
    monkeypatch.setattr(metadata_ops, "start_enrich", lambda a: started.append(a) or True)
    res = client.get("/api/metadata/enrich")
    assert res.status_code == 200
    assert res.get_json() == {"running": False, "done": 0, "total": 0}
    res = client.post("/api/metadata/enrich")
    assert res.status_code == 200
    assert len(started) == 1

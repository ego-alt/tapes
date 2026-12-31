"""The library metadata pass: file tags repair the rows, MusicBrainz fills the
year, the model fills what's left, artist spellings snap onto one name, and the
app can start the pass and watch its progress."""
import pathlib

import llm_caller
from mutagen.easyid3 import EasyID3
from mutagen.id3 import ID3, TCON, TDRC, TPOS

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
    monkeypatch.setattr(metadata_ops, "_search_releases", lambda artist, album: [{"date": "2005-09-27"}])
    app.config["ART_LOOKUP"] = True
    metadata_ops._fill_missing(app)
    assert db.session.get(Track, t.id).year == 2005


def test_an_album_is_asked_about_once_and_its_tracks_share_the_answer(app, add_track, monkeypatch):
    one = add_track(title="One", artist="A", album="Al", year=2001)
    two = add_track(title="Two", artist="A", album="Al")
    asked = []
    monkeypatch.setattr(llm_caller, "available", lambda: True)
    monkeypatch.setattr(metadata_ops, "_search_releases", lambda artist, album: [])
    monkeypatch.setattr(metadata_ops, "album_facts", lambda artist, album: asked.append(album) or {
        "year": 1990, "genre": "Pop"})
    metadata_ops._fill_missing(app)
    assert asked == ["Al"]
    assert [(db.session.get(Track, t.id).year, db.session.get(Track, t.id).genre) for t in (one, two)] == [
        (2001, "Pop"), (2001, "Pop")]
    assert metadata_ops.enrich_state()["unsure"] == 0


def test_the_model_fills_a_loose_track_and_never_overwrites(app, add_track, monkeypatch):
    t = add_track(title="One", artist="A", year=1999)
    monkeypatch.setattr(llm_caller, "available", lambda: True)
    monkeypatch.setattr(metadata_ops, "correct_track", lambda meta: {
        "album": "Al", "year": 2005, "genre": "Pop", "disc_no": 2, "track_no": 1})
    metadata_ops._fill_missing(app)
    row = db.session.get(Track, t.id)
    assert (row.year, row.genre, row.album, row.disc_no) == (1999, "Pop", "Al", 2)


def test_what_nothing_was_sure_of_stays_empty_and_is_counted(app, add_track, monkeypatch):
    t = add_track(title="One", artist="A", album="Al")
    monkeypatch.setattr(llm_caller, "available", lambda: True)
    monkeypatch.setattr(metadata_ops, "_search_releases", lambda artist, album: [])
    monkeypatch.setattr(metadata_ops, "album_facts", lambda artist, album: {"year": None, "genre": None})
    metadata_ops._fill_missing(app)
    assert db.session.get(Track, t.id).year is None
    assert metadata_ops.enrich_state()["unsure"] == 1


def test_the_album_question_keeps_only_a_plausible_year(monkeypatch):
    monkeypatch.setattr(llm_caller, "complete", lambda **kw: None)
    monkeypatch.setattr(llm_caller, "tool_input", lambda message, name: {"year": 3020, "genre": " Indie Rock "})
    assert llm_cleaning.album_facts("A", "Al") == {"year": None, "genre": "Indie Rock"}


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
    monkeypatch.setattr(metadata_ops, "_progress", {"done": 0, "total": 0, "unsure": 0})
    started = []
    monkeypatch.setattr(metadata_ops, "start_enrich", lambda a: started.append(a) or True)
    res = client.get("/api/metadata/enrich")
    assert res.status_code == 200
    assert res.get_json() == {"running": False, "done": 0, "total": 0, "unsure": 0}
    res = client.post("/api/metadata/enrich")
    assert res.status_code == 200
    assert len(started) == 1

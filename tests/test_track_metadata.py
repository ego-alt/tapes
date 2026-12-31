"""Year, disc number and genre: read from the file's tags onto the row, and
shipped to the client with the track."""
import pathlib

from mutagen.easyid3 import EasyID3
from mutagen.id3 import ID3, TCON, TDRC, TPOS, TYER

from models import Track, db
from scan import scan_library

FIXTURE = pathlib.Path(__file__).parent / "fixtures" / "tone-1s.mp3"


def _retag(app, track, **frames):
    path = pathlib.Path(app.config["MUSIC_DIR"]) / track.file_path
    path.write_bytes(FIXTURE.read_bytes())   # mutagen needs real MPEG frames to read tags back
    tags = ID3(path)
    for frame in frames.values():
        tags.add(frame)
    tags.save(path)
    return path


def test_scan_reads_year_disc_and_genre(app, add_track):
    t = add_track(title="One", artist="A", album="Al")
    _retag(app, t, tdrc=TDRC(encoding=3, text="2022"), tpos=TPOS(encoding=3, text="2/3"),
           tcon=TCON(encoding=3, text="Pop"))
    scan_library(app.config["MUSIC_DIR"], app.config["COVER_DIR"], full=True)
    row = db.session.get(Track, t.id)
    assert (row.year, row.disc_no, row.genre) == (2022, 2, "Pop")


def test_scan_falls_back_to_the_old_date_frame(app, add_track):
    t = add_track(title="One", artist="A")
    _retag(app, t, tyer=TYER(encoding=3, text="1997"))
    scan_library(app.config["MUSIC_DIR"], app.config["COVER_DIR"], full=True)
    assert db.session.get(Track, t.id).year == 1997


def test_a_file_without_them_leaves_the_fields_empty(app, add_track):
    t = add_track(title="One", artist="A", year=2020, genre="Rock")
    scan_library(app.config["MUSIC_DIR"], app.config["COVER_DIR"], full=True)
    row = db.session.get(Track, t.id)
    assert (row.year, row.genre) == (None, None)


def test_to_dict_ships_year_disc_and_genre(app, add_track):
    t = add_track(title="One", artist="A", year=2020, disc_no=1, genre="Rock")
    d = t.to_dict()
    assert (d["year"], d["disc"], d["genre"]) == (2020, 1, "Rock")


def test_the_albums_list_carries_a_year_and_a_genre(app, add_track, client):
    add_track(title="One", artist="A", album="Al", year=2005, genre="Pop")
    add_track(title="Two", artist="A", album="Al", year=2003)
    rows = client.get("/api/albums").get_json()
    album = next(r for r in rows if r["name"] == "Al")
    assert (album["year"], album["genre"]) == (2003, "Pop")


def test_the_editor_sets_a_year_and_a_genre_in_the_row_and_the_file(app, add_track, client):
    t = add_track(title="One", artist="A")
    path = pathlib.Path(app.config["MUSIC_DIR"]) / t.file_path
    path.write_bytes(FIXTURE.read_bytes())
    res = client.patch(f"/api/tracks/{t.id}", json={"year": "2005", "genre": " Pop "})
    assert res.status_code == 200
    assert (res.get_json()["year"], res.get_json()["genre"]) == (2005, "Pop")
    tags = EasyID3(str(path))
    assert (tags["date"], tags["genre"]) == (["2005"], ["Pop"])
    assert client.patch(f"/api/tracks/{t.id}", json={"year": "1066"}).status_code == 400

"""Radio's "Because you played" rows: the artist played most lately and the
album most played by anyone else, each with songs that go with it but aren't its own."""
from datetime import timedelta

import radio
from models import Play, User, db, utcnow


def _played(uid, track, times, days_ago=1):
    for _ in range(times):
        db.session.add(Play(user_id=uid, track_id=track.id, played_at=utcnow() - timedelta(days=days_ago)))
    db.session.commit()


def test_rows_seed_from_recent_plays_and_leave_out_the_seeds_own(client, add_track):
    """The album row skips the top artist's albums, so the two rows differ; old plays don't count."""
    client.get("/")
    uid = User.query.one().id
    sza = [add_track(title=f"S{i}", artist="SZA", album="SOS") for i in range(3)]
    others = [add_track(title=f"O{i}", artist=f"Other {i}", album=f"Al {i}") for i in range(6)]
    _played(uid, sza[0], 5)
    _played(uid, others[0], 2)
    _played(uid, others[1], 9, days_ago=30)
    rows = radio.because(uid)
    assert [r["seed"] for r in rows] == ["SZA", "Al 0"]
    assert all(t.artist != "SZA" for t in rows[0]["tracks"])
    assert all(t.album != "Al 0" for t in rows[1]["tracks"])
    assert len(rows[0]["tracks"]) >= 3


def test_the_shelf_gets_them_as_songs(client, add_track):
    client.get("/")
    uid = User.query.one().id
    seed = add_track(title="Kill Bill", artist="SZA", album="SOS")
    for i in range(4):
        add_track(title=f"O{i}", artist=f"Other {i}")
    _played(uid, seed, 3)
    rows = client.get("/api/because").get_json()
    assert rows[0]["seed"] == "SZA" and rows[0]["tracks"][0]["title"].startswith("O")
    assert client.get("/api/because").get_json() == rows


def test_nothing_played_lately_means_no_rows(client, add_track):
    client.get("/")
    add_track(title="One")
    assert client.get("/api/because").get_json() == []

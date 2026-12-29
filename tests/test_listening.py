"""What you listened to, for the MCP server: a period's top songs, artists and
albums, and song search sorted by plays or by when they were added."""
from datetime import UTC, datetime

from models import Play, User, db


def _me(client):
    client.get("/api/playlists")          # standalone mode signs in the local user
    return User.query.one().id


def _play(app, track, user_id, when, times=1):
    for _ in range(times):
        db.session.add(Play(user_id=user_id, track_id=track.id, played_at=when))
    db.session.commit()


def test_summary_counts_a_period_and_ranks_songs_artists_and_albums(app, client, add_track):
    uid = _me(client)
    a = add_track(title="Ocean", artist="Fike", album="Sunburn", duration_s=120.0)
    b = add_track(title="Tide", artist="Fike", album="Sunburn", duration_s=120.0)
    c = add_track(title="Loner", artist="Other", duration_s=240.0)
    may = datetime(2026, 5, 1, 12, tzinfo=UTC)
    _play(app, a, uid, may, times=3)
    _play(app, b, uid, may)
    _play(app, c, uid, may, times=2)
    _play(app, c, uid, datetime(2025, 12, 31, 23, tzinfo=UTC), times=9)   # last year
    _play(app, a, uid, datetime(2027, 1, 1, 0, tzinfo=UTC))                # next year
    s = client.get("/api/plays/summary?from=2026-01-01&to=2026-12-31").get_json()
    assert (s["plays"], s["songs"], s["minutes"]) == (6, 3, 16)
    assert [(t["title"], t["plays"]) for t in s["tracks"]] == [("Ocean", 3), ("Loner", 2), ("Tide", 1)]
    assert s["artists"] == [{"name": "Fike", "plays": 4, "songs": 2}, {"name": "Other", "plays": 2, "songs": 1}]
    assert s["albums"] == [{"album": "Sunburn", "artist": "Fike", "plays": 4}]
    assert client.delete(f"/api/tracks/{a.id}").status_code == 204
    assert client.get("/api/plays/summary?from=2026-01-01&to=2026-12-31").get_json()["plays"] == 3, (
        "deleted songs drop out"
    )


def test_summary_days_follow_the_time_zone(app, client, add_track):
    a = add_track(title="Ocean")
    _play(app, a, _me(client), datetime(2025, 12, 31, 23, 30, tzinfo=UTC))   # 1 Jan in Hong Kong
    year = "/api/plays/summary?from=2026-01-01&to=2026-12-31"
    assert client.get(year).get_json()["plays"] == 0
    assert client.get(year + "&tz=Asia/Hong_Kong").get_json()["plays"] == 1
    assert client.get(year + "&tz=Mars/Base").status_code == 400


def test_summary_needs_a_sensible_range(client):
    assert client.get("/api/plays/summary?from=2026-01-01").status_code == 400
    assert client.get("/api/plays/summary?from=2026-02-01&to=2026-01-01").status_code == 400


def test_search_can_sort_and_list_without_words(app, client, add_track):
    old = add_track(title="Old", artist="Fike")
    add_track(title="New", artist="Fike")
    _play(app, old, _me(client), datetime(2026, 5, 1, tzinfo=UTC), times=2)
    def titles(**q):
        return [t["title"] for t in client.get("/api/tracks", query_string=q).get_json()]

    assert titles(sort="most") == ["Old", "New"]
    assert titles(sort="added", q="fike") == ["New", "Old"]
    assert client.get("/api/tracks").status_code == 400
    assert client.get("/api/tracks?q=x&sort=loud").status_code == 400


def test_playstate_says_what_was_playing_and_when(client, add_track):
    t = add_track(title="Ocean")
    client.put("/api/playstate", json={"context": "music", "queue": [t.id], "index": 0, "position": 42})
    state = client.get("/api/playstate").get_json()
    assert state["context"] == "music" and state["queue"][0]["title"] == "Ocean" and state["position"] == 42
    assert state["updated_at"].startswith(str(datetime.now(UTC).year))

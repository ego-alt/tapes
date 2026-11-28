"""Followed shows keep their episode lists current on their own, one show at a
time, metadata only (the audio still downloads when an episode is played)."""
from datetime import timedelta

import pytest

import podcasts
from models import Episode, Show, User, db, utcnow


def _user(client):
    client.get("/api/podcast/shows")   # attaches the local user
    return User.query.one().id


def _feed(*guids):
    return [{"guid": g, "title": g.upper(), "source_url": f"http://x/{g}.mp3", "source_type": "rss"} for g in guids]


def _show(uid, title, *, refreshed_hours_ago=None, source_url="http://x/feed", source_type="rss"):
    s = Show(user_id=uid, title=title, source_type=source_type, source_url=source_url)
    if refreshed_hours_ago is not None:
        s.last_refreshed_at = utcnow() - timedelta(hours=refreshed_hours_ago)
    db.session.add(s)
    db.session.commit()
    return s


def test_a_due_show_gets_its_new_episodes_listed_not_downloaded(client, monkeypatch):
    uid = _user(client)
    show = _show(uid, "Feed", refreshed_hours_ago=7)
    podcasts.upsert_episodes(uid, show.id, _feed("g1"))
    db.session.commit()
    monkeypatch.setattr(podcasts, "parse_feed", lambda url, kind: (None, _feed("g1", "g2")))

    assert podcasts.refresh_due_show() is True
    eps = Episode.query.filter_by(show_id=show.id).order_by(Episode.guid).all()
    assert [e.guid for e in eps] == ["g1", "g2"]
    assert all(e.status == "new" and not e.file_path for e in eps)   # catalogued only
    assert show.last_refreshed_at > utcnow() - timedelta(minutes=1)


def test_only_shows_that_are_due_and_have_a_feed_are_refreshed(client, monkeypatch):
    uid = _user(client)
    _show(uid, "Fresh", refreshed_hours_ago=1)
    _show(uid, "Manual", source_url="", source_type="manual")
    monkeypatch.setattr(podcasts, "parse_feed", lambda *a: pytest.fail("nothing is due"))
    assert podcasts.refresh_due_show() is False


def test_the_show_checked_longest_ago_goes_first(client, monkeypatch):
    uid = _user(client)
    _show(uid, "Older", refreshed_hours_ago=30, source_url="http://x/older")
    _show(uid, "Never", source_url="http://x/never")
    _show(uid, "Old", refreshed_hours_ago=10, source_url="http://x/old")
    asked = []
    monkeypatch.setattr(podcasts, "parse_feed", lambda url, kind: (asked.append(url), (None, []))[1])
    for _ in range(4):
        podcasts.refresh_due_show()
    assert asked == ["http://x/never", "http://x/older", "http://x/old"]


def test_a_broken_feed_waits_for_the_next_round_and_doesnt_stop_the_rest(client, monkeypatch):
    uid = _user(client)
    broken = _show(uid, "Broken", refreshed_hours_ago=20, source_url="http://x/broken")
    _show(uid, "Fine", refreshed_hours_ago=10, source_url="http://x/fine")

    def parse(url, kind):
        if url.endswith("broken"):
            raise ValueError("yt-dlp could not read that URL")
        return None, _feed("f1")

    monkeypatch.setattr(podcasts, "parse_feed", parse)
    assert podcasts.refresh_due_show() is True     # the broken one, marked as tried
    assert podcasts.refresh_due_show() is True     # then the fine one
    assert podcasts.refresh_due_show() is False
    assert broken.last_refreshed_at > utcnow() - timedelta(minutes=1)
    assert Episode.query.filter_by(guid="f1").count() == 1


def test_the_refresh_button_uses_the_same_refresh(client, monkeypatch):
    uid = _user(client)
    show = _show(uid, "Feed", refreshed_hours_ago=1)
    monkeypatch.setattr(podcasts, "parse_feed", lambda url, kind: (None, _feed("a", "b")))
    assert client.post(f"/api/podcast/shows/{show.id}/refresh").get_json() == {"added": 2}

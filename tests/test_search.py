"""GET /api/search: the whole library by kind, typos forgiven."""
from models import Episode, Show, User, db
from search import score, words


def test_words_set_aside_accents_case_and_punctuation():
    assert words("ROSALÍA — Fred again..") == ["rosalia", "fred", "again"]


def test_a_typo_or_a_swap_still_matches_but_ranks_below_the_spelling():
    assert score(words("fred agian"), "Fred again..") > 0
    assert score(words("delila"), "Delilah (pull me out of this)") > score(words("dlilah"), "Delilah") > 0
    assert score(words("fred again"), "Fred again..") > score(words("fred agian"), "Fred again..")
    assert score(words("pnk"), "Pink Moon") == 0


def _library(client, add_track):
    client.get("/")
    uid = User.query.one().id
    add_track(title="Delilah (pull me out of this)", artist="Fred again..", album="Actual Life 3", has_cover=True)
    add_track(title="adore u", artist="Fred again..", album="ten days")
    add_track(title="Pink Moon", artist="Nick Drake", album="Pink Moon")
    show = Show(user_id=uid, title="Song Exploder", source_type="rss", source_url="http://x/feed")
    db.session.add(show)
    db.session.commit()
    db.session.add_all([
        Episode(user_id=uid, show_id=show.id, title="Fred again.. on making ten days", source_url="http://x/1.mp3",
                source_type="rss"),
        Episode(user_id=uid, show_id=show.id, title="Hidden", source_url="http://x/2.mp3", source_type="rss",
                hidden_at=db.func.now()),
    ])
    db.session.commit()


def test_one_search_answers_by_kind(client, add_track):
    _library(client, add_track)
    found = client.get("/api/search?q=fred agian").get_json()
    assert [a["name"] for a in found["artists"]["items"]] == ["Fred again.."]
    assert found["artists"]["items"][0] == {"name": "Fred again..", "count": 2, "albums": 2}
    assert {a["name"] for a in found["albums"]["items"]} == {"Actual Life 3", "ten days"}
    assert found["songs"]["total"] == 2
    assert [e["title"] for e in found["episodes"]["items"]] == ["Fred again.. on making ten days"]
    assert found["episodes"]["items"][0]["show"] == "Song Exploder"
    assert found["shows"]["total"] == 0


def test_a_show_is_found_by_name_and_its_episodes_by_the_show(client, add_track):
    _library(client, add_track)
    found = client.get("/api/search?q=song exploder").get_json()
    assert [s["title"] for s in found["shows"]["items"]] == ["Song Exploder"]
    assert found["episodes"]["total"] == 1


def test_one_kind_pages_from_an_offset(client, add_track):
    _library(client, add_track)
    page = client.get("/api/search?q=fred&kind=songs&offset=1").get_json()
    assert list(page) == ["songs"] and page["songs"]["total"] == 2 and len(page["songs"]["items"]) == 1
    assert client.get("/api/search?q=fred&kind=books").status_code == 400
    assert client.get("/api/search?q=").get_json()["songs"] == {"items": [], "total": 0}

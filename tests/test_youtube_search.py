"""YouTube can be searched without downloading anything."""
import youtube


def test_youtube_search_lists_videos_and_their_channels(client, monkeypatch):
    seen = {}

    def fake(url, *, end, timeout):
        seen["url"], seen["end"] = url, end
        return {
            "entries": [
                {
                    "id": "abc",
                    "title": "Talk",
                    "channel": "Chan",
                    "channel_url": "https://www.youtube.com/channel/UC1",
                    "duration": 3600,
                },
                None,
                {"title": "no id"},
            ]
        }

    monkeypatch.setattr(youtube, "flat_playlist_json", fake)
    r = client.get("/api/youtube/search?q=dwarkesh%20podcast&limit=3")
    assert r.status_code == 200
    assert r.get_json() == [{"title": "Talk", "url": "https://www.youtube.com/watch?v=abc", "channel": "Chan",
                             "channel_url": "https://www.youtube.com/channel/UC1", "duration": 3600}]
    assert seen == {"url": "ytsearch3:dwarkesh podcast", "end": 3}


def test_youtube_search_needs_words_and_says_when_youtube_is_out_of_reach(client, monkeypatch):
    assert client.get("/api/youtube/search?q=%20").status_code == 400
    monkeypatch.setattr(youtube, "flat_playlist_json", lambda *a, **k: None)
    r = client.get("/api/youtube/search?q=x")
    assert r.status_code == 502 and "Couldn't search YouTube" in r.get_json()["error"]

"""The LLM tag pass through llm-caller: what it sends, what it reads back, and
how it falls back. The model is faked; no network."""

from types import SimpleNamespace

import llm_caller
import pytest

import llm_cleaning


def _tool_answer(**fields):
    raw = {"title": "Warm Static", "artist": "The Reels", "confidence": "high", "enriched": []} | fields
    return SimpleNamespace(content=[SimpleNamespace(type="thinking", thinking="…"),
                                    SimpleNamespace(type="tool_use", name="corrected_metadata", input=raw)])


@pytest.fixture
def model(monkeypatch):
    """A configured model that answers every track; returns what was sent."""
    monkeypatch.setenv("LLM_BASE_URL", "http://mini:8000")
    monkeypatch.setenv("LLM_API_KEY", "k")
    monkeypatch.setenv("LLM_MODEL", "test-model")
    sent = []
    monkeypatch.setattr(llm_caller, "complete", lambda **kw: sent.append(kw) or _tool_answer())
    return sent


def test_correct_track_sends_a_forced_tool_call_and_reads_its_answer(model):
    result = llm_cleaning.correct_track({"filename": "x", "title": "warm static (official video)"})
    assert result == {
        "title": "Warm Static",
        "artist": "The Reels",
        "confidence": "high",
        "album": None,
        "track_no": None,
        "year": None,
        "genre": None,
        "disc_no": None,
    }
    sent = model[0]
    assert sent["tool_choice"] == {"type": "tool", "name": "corrected_metadata"} and sent["temperature"] == 0
    assert sent["timeout"] == llm_cleaning.TIMEOUT and sent["max_tokens"] == 512
    assert "Current title: warm static (official video)" in sent["messages"][0]["content"]


def test_correct_track_returns_none_when_the_model_refuses(model, monkeypatch):
    def refused(**kw):
        raise llm_caller.LLMError("400: bad request")

    monkeypatch.setattr(llm_caller, "complete", refused)
    assert llm_cleaning.correct_track({"filename": "x"}) is None


def test_correct_track_passes_on_a_model_that_cant_be_reached(model, monkeypatch):
    def down(**kw):
        raise llm_caller.Unreachable("the mini isn't answering")

    monkeypatch.setattr(llm_caller, "complete", down)
    with pytest.raises(llm_caller.Unreachable):
        llm_cleaning.correct_track({"filename": "x"})


def test_correct_tracks_stops_when_the_model_stops_answering(model, monkeypatch):
    answers = iter([None, None])

    def complete(**kw):
        if next(answers, "down") == "down":
            raise llm_caller.Unreachable("the mini went to sleep")
        model.append(kw)
        return _tool_answer()

    monkeypatch.setattr(llm_caller, "complete", complete)
    progress = []
    results = llm_cleaning.correct_tracks(
        [(i, {"filename": f"t{i}"}) for i in range(5)], on_item=lambda n, total: progress.append((n, total))
    )
    assert list(results) == ["0", "1"] and progress == [(1, 5), (2, 5)]


def test_correct_tracks_asks_nothing_when_not_set_up(monkeypatch):
    monkeypatch.setattr(llm_caller, "complete", lambda **kw: pytest.fail("not set up: no call"))
    assert llm_cleaning.correct_tracks([(0, {"filename": "x"})]) == {}


def test_year_genre_and_disc_only_count_when_flagged():
    raw = {"title": "T", "artist": "A", "album": None, "track_no": None, "year": 2022,
           "genre": "Pop", "disc_no": 2, "confidence": "high", "enriched": []}
    got = llm_cleaning._normalize(raw)
    assert (got["year"], got["genre"], got["disc_no"]) == (None, None, None)
    raw["enriched"] = ["year", "genre", "disc"]
    got = llm_cleaning._normalize(raw)
    assert (got["year"], got["genre"], got["disc_no"]) == (2022, "Pop", 2)
    raw["year"] = 1800
    assert llm_cleaning._normalize(raw)["year"] is None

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
    monkeypatch.setenv("LLM_API_KEY", "k")
    monkeypatch.setenv("LLM_MODEL", "test-model")
    sent = []
    monkeypatch.setattr(llm_caller, "complete", lambda **kw: sent.append(kw) or _tool_answer())
    return sent


def test_correct_track_sends_a_forced_tool_call_and_reads_its_answer(model):
    result = llm_cleaning.correct_track({"filename": "x", "title": "warm static (official video)"})
    assert result == {"title": "Warm Static", "artist": "The Reels", "confidence": "high", "album": None, "track_no": None}
    sent = model[0]
    assert sent["tool_choice"] == {"type": "tool", "name": "corrected_metadata"} and sent["temperature"] == 0
    assert "Current title: warm static (official video)" in sent["messages"][0]["content"]


def test_correct_track_falls_back_when_not_set_up(monkeypatch):
    monkeypatch.delenv("LLM_MODEL", raising=False)
    monkeypatch.setattr(llm_caller, "complete", lambda **kw: pytest.fail("not set up: no call"))
    assert llm_cleaning.correct_track({"filename": "x"}) is None


def test_correct_track_falls_back_when_the_call_fails(model, monkeypatch):
    def down(**kw):
        raise llm_caller.LLMError("the mini isn't answering")

    monkeypatch.setattr(llm_caller, "complete", down)
    assert llm_cleaning.correct_track({"filename": "x"}) is None


def test_correct_tracks_stops_when_the_model_stops_answering(model, monkeypatch):
    monkeypatch.setattr(llm_caller, "available", lambda: len(model) < 2)   # it stops after two answers
    progress = []
    results = llm_cleaning.correct_tracks([(i, {"filename": f"t{i}"}) for i in range(5)], on_item=lambda n, total: progress.append((n, total)))
    assert list(results) == ["0", "1"] and progress == [(1, 5), (2, 5)]

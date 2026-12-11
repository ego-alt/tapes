"""Health: Tapes says it's unhealthy when the music disk has dropped off (MEDIA_MARKER)."""
import pathlib


def test_healthy_without_a_marker_to_check(client):
    assert client.get("/healthz").status_code == 200


def test_unhealthy_when_the_disk_marker_is_missing(app, client, monkeypatch):
    monkeypatch.setenv("MEDIA_MARKER", ".home-stack-media")
    r = client.get("/healthz")
    assert r.status_code == 503 and b"music disk" in r.data
    (pathlib.Path(app.config["MUSIC_DIR"]) / ".home-stack-media").write_text("on the disk")
    assert client.get("/healthz").status_code == 200

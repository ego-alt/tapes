"""Record what the Python app answers, for the Rust port to match (docs/architecture.md).

    uv run python parity/dump.py            # writes parity/reference/session.json

Builds a fixed library in a temp folder with the clock frozen, plays the scripted
session in parity/session.py through the app, and keeps every response (status, the
headers that matter, the body) and every table's rows afterwards. Bodies that aren't
JSON or text are kept as their length and SHA-256. Timestamps the database fills in
itself (CURRENT_TIMESTAMP) are written as "<db-now>", since no clock can be frozen there.
The library as seeded, before the session, is kept in parity/reference/fixture/ for the
Rust binary to start from.

Two kinds of step are compared loosely by the replay: "loose" ones (keep-playing picks
at random, unseeded: same status and count, only songs from the library) and "image"
ones (a JPEG the server encodes: same status, type and pixel size).
"""
import hashlib
import io
import json
import os
import pathlib
import random
import re
import shutil
import sqlite3
import sys
import tempfile
from datetime import UTC, date, datetime, timedelta

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "parity"))

NOW = datetime(2026, 12, 1, 12, 0, tzinfo=UTC)
SESSION = (NOW.strftime("%Y-%m-%d %H:%M:%S"), (NOW + timedelta(days=1)).strftime("%Y-%m-%d %H:%M:%S"))
STAMP = re.compile(r"^(\d{4}-\d{2}-\d{2})[ T](\d{2}:\d{2}:\d{2})")
KEEP_HEADERS = ("content-type", "cache-control", "content-range", "accept-ranges", "content-length", "location")


class SeededRandom(random.Random):
    """random.Random, but an unseeded one starts from 0, so the record is the same each run."""

    def __init__(self, x=None):
        super().__init__(0 if x is None else x)


class FrozenDate(date):
    @classmethod
    def today(cls):
        return NOW.date()


def freeze():
    """Every module's clock starts at NOW and runs on from there (so what was saved last is
    still later), and today is NOW's day."""
    import models
    start = datetime.now(UTC)
    frozen = lambda: NOW + (datetime.now(UTC) - start)  # noqa: E731
    for mod in list(sys.modules.values()):
        if not str(getattr(mod, "__file__", "") or "").startswith(str(ROOT)) or ".venv" in str(mod.__file__):
            continue
        if getattr(mod, "utcnow", None) is models.utcnow:
            mod.utcnow = frozen
        if getattr(mod, "date", None) is date:
            mod.date = FrozenDate
    models.utcnow = frozen
    import radio
    radio.random = type("random", (), {"Random": SeededRandom})


def masked(value, started):
    """Timestamps the session wrote, from the running clock or the database's own, as "<now>"."""
    if isinstance(value, dict):
        return {k: masked(v, started) for k, v in value.items()}
    if isinstance(value, list):
        return [masked(v, started) for v in value]
    if isinstance(value, str) and (m := STAMP.match(value)):
        at = f"{m[1]} {m[2]}"
        if at >= started or SESSION[0] <= at < SESSION[1]:
            return "<now>"
    return value


def raw_body(name):
    """The files the session uploads."""
    if name == "png":
        buf = io.BytesIO()
        from PIL import Image
        Image.new("RGB", (300, 200), (10, 200, 90)).save(buf, "PNG")
        return buf.getvalue()
    return b"not a picture"


def body_of(resp, started):
    data = resp.get_data()
    ctype = resp.headers.get("Content-Type", "")
    if "json" in ctype:
        return {"json": masked(json.loads(data or b"null"), started)}
    if (ctype.startswith("text/") or "javascript" in ctype or "xml" in ctype) and len(data) < 16384:
        return {"text": data.decode()}
    out = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    if ctype.startswith("image/"):
        from PIL import Image
        out["size"] = list(Image.open(io.BytesIO(data)).size)
    return out


def tables(db_path, started):
    con = sqlite3.connect(db_path)
    out = {}
    names = [r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")]
    for name in names:
        cur = con.execute(f'SELECT * FROM "{name}" ORDER BY rowid')
        cols = [c[0] for c in cur.description]
        rows = []
        for row in cur.fetchall():
            rec = {}
            for c, v in zip(cols, row, strict=True):
                rec[c] = masked(v, started)
            rows.append(rec)
        out[name] = {"columns": cols, "rows": rows}
    con.close()
    return out


def main():
    for flag in ("ART_LOOKUP", "FINGERPRINT_DEDUP", "AUDIO_ANALYSIS", "PODCAST_AUTO_REFRESH"):
        os.environ[flag] = "0"
    os.environ.pop("AUTH_PROXY_HEADER", None)
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="tapes-parity-"))
    import seed
    import session
    from flask_migrate import upgrade

    from app import create_app

    app = create_app({
        "TESTING": True,
        "SQLALCHEMY_DATABASE_URI": f"sqlite:///{tmp / 'music.db'}",
        "MUSIC_DIR": str(tmp / "music"),
        "COVER_DIR": str(tmp / "covers"),
        "PODCAST_DIR": str(tmp / "music" / "_podcasts"),
    })
    started = datetime.now(UTC).strftime("%Y-%m-%d %H:%M:%S")
    with app.app_context():
        upgrade()
        freeze()
        seed.build(app, NOW)
        from models import db
        db.session.commit()
        db.session.execute(db.text("PRAGMA wal_checkpoint(TRUNCATE)"))
        fixture = ROOT / "parity" / "reference" / "fixture"
        shutil.rmtree(fixture, ignore_errors=True)
        shutil.copytree(tmp, fixture, ignore=shutil.ignore_patterns("*-wal", "*-shm"))
        client = app.test_client()
        steps = []
        for step in session.STEPS:
            method, path = step["method"], step["path"]
            if "raw" in step:
                resp = client.open(path, method=method, data=raw_body(step["raw"]), headers=step.get("send_headers"))
            else:
                resp = client.open(path, method=method, json=step.get("json"), headers=step.get("send_headers"))
            steps.append({
                **step,
                "status": resp.status_code,
                "headers": {h: resp.headers[h] for h in KEEP_HEADERS if h in resp.headers},
                "body": body_of(resp, started),
            })
    out = ROOT / "parity" / "reference" / "session.json"
    out.parent.mkdir(exist_ok=True)
    record = {"now": NOW.isoformat(), "started": started, "steps": steps, "tables": tables(tmp / "music.db", started)}
    out.write_text(json.dumps(record, indent=1, ensure_ascii=False, sort_keys=True) + "\n")
    print(f"{len(steps)} steps -> {out.relative_to(ROOT)}")


if __name__ == "__main__":
    main()

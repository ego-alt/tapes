"""Play the recorded session against the Rust binary and say where it differs.

    cargo build --release --manifest-path rust/Cargo.toml
    uv run python parity/replay.py [--only REGEX] [--show N]

Starts rust/target/release/tapes on a copy of parity/reference/fixture/ with the clock
frozen as the reference's was, replays every step of parity/session.py, and compares each
answer (status, the headers the reference keeps, the body) and then every table. "loose"
steps match on status and count, with only songs from the library; "image" steps on status,
type and pixel size. --only limits the report to steps whose path matches. Exit 1 on any
difference.
"""
import argparse
import json
import os
import pathlib
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "parity"))

import dump  # noqa: E402


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Answer:
    """A urllib response in the shape dump.body_of reads."""

    def __init__(self, status, headers, data):
        self.status_code, self.headers, self._data = status, headers, data

    def get_data(self):
        return self._data


def call(base, step):
    data = dump.raw_body(step["raw"]) if "raw" in step else (
        json.dumps(step["json"]).encode() if step.get("json") is not None else None)
    req = urllib.request.Request(base + step["path"], data=data, method=step["method"])
    if "json" in step and step["json"] is not None:
        req.add_header("Content-Type", "application/json")
    for k, v in (step.get("send_headers") or {}).items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return Answer(r.status, r.headers, r.read())
    except urllib.error.HTTPError as e:
        return Answer(e.code, e.headers, e.read())


def shape(x, library_ids):
    """What chance can't change: lists of songs become how many there are (or "stranger"
    when one isn't in the library), the rest stays."""
    if isinstance(x, list) and x and all(isinstance(t, dict) and "duration" in t for t in x):
        return f"{len(x)} songs" if all(t["id"] in library_ids for t in x) else "stranger"
    if isinstance(x, list):
        return [shape(v, library_ids) for v in x]
    if isinstance(x, dict):
        return {k: shape(v, library_ids) for k, v in x.items()}
    return x


def compare(ref, got, library_ids):
    """What differs between a recorded step and the Rust answer, as short lines."""
    out = []
    if ref["status"] != got["status"]:
        out.append(f"status {ref['status']} vs {got['status']}")
    if ref.get("loose"):
        a, b = shape(ref["body"].get("json"), library_ids), shape(got["body"].get("json"), library_ids)
        if a != b:
            out.append(f"loose: {str(a)[:120]} vs {str(b)[:120]}")
        return out
    if ref.get("image"):
        if ref["body"].get("size") != got["body"].get("size"):
            out.append(f"image size {ref['body'].get('size')} vs {got['body'].get('size')}")
        return out
    for h in sorted(set(ref["headers"]) | set(got["headers"])):
        if ref["headers"].get(h) != got["headers"].get(h):
            out.append(f"header {h}: {ref['headers'].get(h)!r} vs {got['headers'].get(h)!r}")
    if ref["body"] != got["body"]:
        out.append("body: " + first_difference(ref["body"], got["body"]))
    return out


def first_difference(a, b, path=""):
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(set(a) | set(b)):
            if k not in a or k not in b:
                return f"{path}.{k} only in {'reference' if k in a else 'rust'}"
            if a[k] != b[k]:
                return first_difference(a[k], b[k], f"{path}.{k}")
    if isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            return f"{path}: {len(a)} items vs {len(b)}"
        for i, (x, y) in enumerate(zip(a, b, strict=True)):
            if x != y:
                return first_difference(x, y, f"{path}[{i}]")
    return f"{path}: {str(a)[:100]!r} vs {str(b)[:100]!r}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", default="")
    ap.add_argument("--show", type=int, default=40)
    args = ap.parse_args()
    ref = json.loads((ROOT / "parity" / "reference" / "session.json").read_text())
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="tapes-replay-"))
    shutil.copytree(ROOT / "parity" / "reference" / "fixture", tmp, dirs_exist_ok=True)
    port = free_port()
    env = {**os.environ, "TAPES_ROOT": str(ROOT), "INSTANCE_DIR": str(tmp), "MUSIC_DIR": str(tmp / "music"),
           "PODCAST_DIR": str(tmp / "music" / "_podcasts"), "TAPES_NOW": ref["now"], "ART_LOOKUP": "0",
           "FINGERPRINT_DEDUP": "0", "AUDIO_ANALYSIS": "0", "PODCAST_AUTO_REFRESH": "0", "SPOTIFY_WANTED": "0",
           "LLM_BASE_URL": "", "PORT": str(port)}
    env.pop("AUTH_PROXY_HEADER", None)
    started = ref["started"]   # anything the database's clock wrote since the reference began
    server = subprocess.Popen([str(ROOT / "rust" / "target" / "release" / "tapes"), "serve"], env=env)
    base = f"http://127.0.0.1:{port}"
    try:
        for _ in range(100):
            try:
                urllib.request.urlopen(base + "/healthz", timeout=1)
                break
            except OSError:
                time.sleep(0.05)
        library_ids = {row["id"] for row in ref["tables"]["tracks"]["rows"]}
        only = re.compile(args.only)
        passed, failed = 0, []
        for step in ref["steps"]:
            resp = call(base, step)
            got = {"status": resp.status_code,
                   "headers": {h: resp.headers[h] for h in dump.KEEP_HEADERS if resp.headers.get(h) is not None},
                   "body": dump.body_of(resp, started)}
            problems = compare(step, got, library_ids)
            if not only.search(step["path"]):
                continue
            if problems:
                failed.append((step, problems))
            else:
                passed += 1
    finally:
        server.terminate()
        server.wait()
    tables = dump.tables(tmp / "music.db", started)
    table_problems = [f"{name}: {first_difference(ref['tables'][name], tables.get(name))}"
                      for name in sorted(ref["tables"]) if ref["tables"][name] != tables.get(name)]
    for step, problems in failed[: args.show]:
        print(f"{step['method']} {step['path']}")
        for p in problems:
            print(f"    {p}")
    for line in table_problems:
        print(f"table {line}")
    print(f"{passed} steps match, {len(failed)} differ, {len(table_problems)} tables differ")
    sys.exit(1 if failed or table_problems else 0)


if __name__ == "__main__":
    main()

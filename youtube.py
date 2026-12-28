"""Small YouTube helpers shared by the ripper (downloader.py), the podcast feed
layer (podcasts.py) and search: URL classification/parsing and the flat-playlist
metadata fetch, which downloads nothing. Stdlib only — no Flask, no DB."""
import json
import subprocess
import sys
from urllib.parse import parse_qs, urlparse

import netguard

HOSTS = ("youtube.com", "youtu.be", "music.youtube.com")


def is_youtube(url: str) -> bool:
    try:
        host = (urlparse(url).hostname or "").lower()
    except Exception:  # noqa: BLE001
        return False
    host = host[4:] if host.startswith("www.") else host
    return any(host == h or host.endswith("." + h) for h in HOSTS)


def video_id(url: str) -> str | None:
    """The YouTube video id for a watch / youtu.be URL, or None."""
    try:
        u = urlparse(url)
        if "youtu.be" in (u.netloc or ""):
            return u.path.lstrip("/") or None
        return (parse_qs(u.query).get("v") or [None])[0]
    except Exception:  # noqa: BLE001
        return None


def canonical_watch_url(url: str) -> str:
    """Reduce a single-video URL to a canonical watch URL (drops list=, etc.)."""
    vid = video_id(url)
    return f"https://www.youtube.com/watch?v={vid}" if vid else url


def search(query: str, limit: int = 10):
    """Search YouTube for videos (yt-dlp's ytsearch, metadata only, nothing
    downloaded). A list of {title, url, channel, channel_url, duration}, or None
    when YouTube couldn't be asked."""
    data = flat_playlist_json(f"ytsearch{limit}:{query}", end=limit, timeout=60)
    if data is None:
        return None
    results = []
    for e in data.get("entries") or []:
        if not e or not e.get("id"):
            continue
        results.append({
            "title": e.get("title") or "(untitled)",
            "url": f"https://www.youtube.com/watch?v={e['id']}",
            "channel": e.get("channel") or e.get("uploader") or "",
            "channel_url": e.get("channel_url") or e.get("uploader_url") or "",
            "duration": e.get("duration"),
        })
    return results


def flat_playlist_json(url: str, *, end: int, timeout: int):
    """yt-dlp's flat-playlist single-JSON dump → parsed dict, or None on failure."""
    result = subprocess.run(
        [sys.executable, "-m", "yt_dlp",
         "--flat-playlist", "--dump-single-json", "--no-warnings",
         "--playlist-end", str(end), "--proxy", netguard.proxy_url(), url],
        capture_output=True, text=True, timeout=timeout,
    )
    if result.returncode != 0:
        return None
    try:
        return json.loads(result.stdout)
    except (json.JSONDecodeError, ValueError):
        return None

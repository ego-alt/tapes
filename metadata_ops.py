"""Library-side metadata fixes: the model's pass for rips it missed (asked again
in the background), and edits to a whole album (name, artist, cover). Each one
writes the file tags and keeps the DB row (and cover thumbnail) in step."""
import logging
import pathlib

import llm_caller

from models import Track, db
from scan import _write_cover, partial_hash

log = logging.getLogger("tapes.metadata")


def _path(app, track) -> pathlib.Path:
    return pathlib.Path(app.config["MUSIC_DIR"]) / track.file_path


def refresh_from_tags(app, track):
    """Copy title/artist/album from the file's tags back onto the row."""
    from mutagen.easyid3 import EasyID3
    try:
        tags = EasyID3(str(_path(app, track)))
    except Exception:  # noqa: BLE001 — leave the row as it was
        return
    first = lambda k: (tags.get(k) or [None])[0]  # noqa: E731
    track.title = first("title") or track.title
    track.artist = first("artist")
    track.album = first("album")


def set_cover(app, track, jpg_bytes: bytes) -> bool:
    """Embed a cover in the file and refresh the row's thumbnail. The file's
    content hash changes with its tags, so the thumbnail is re-keyed."""
    from art import embed_cover
    path = _path(app, track)
    embed_cover(str(path), jpg_bytes)
    st = path.stat()
    track.file_hash = partial_hash(str(path), st.st_size)
    track.size_bytes, track.mtime = st.st_size, st.st_mtime
    track.has_cover = _write_cover(jpg_bytes, path, pathlib.Path(app.config["COVER_DIR"]), track.file_hash)
    return track.has_cover


RETRY_EVERY_S = 600   # how often to look for rips the model missed
RETRY_BATCH = 20      # at most this many a round, oldest first


def retry_missed(app) -> int:
    """Ask the model again about rips it missed (marked needs_llm: it was off or
    busy), oldest first, while it answers; a MusicBrainz cover follows when the
    answer gives an album. Returns how many it did."""
    from downloader import _clean_tag
    done = 0
    for t in Track.query.filter(Track.needs_llm.is_(True)).order_by(Track.id).limit(RETRY_BATCH).all():
        if not llm_caller.available():
            break
        missed = _clean_tag(str(_path(app, t)), source={"url": t.source_url} if t.source_url else None)
        refresh_from_tags(app, t)
        t.needs_llm = missed
        db.session.commit()
        if missed:
            break
        done += 1
        if app.config.get("ART_LOOKUP", True) and not t.has_cover and t.artist and t.album:
            try:
                from art import fetch_cover
                img = fetch_cover(t.artist, t.album)
                if img:
                    set_cover(app, t, img)
                    db.session.commit()
            except Exception:  # noqa: BLE001 — art is best-effort
                pass
    return done


def retry_loop(app):
    """Background: retry_missed every RETRY_EVERY_S. One gunicorn worker does it,
    whichever takes the lock file first."""
    import fcntl
    import time

    lock = open(pathlib.Path(app.instance_path) / "model-retry.lock", "w")   # held for as long as the loop runs
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        return
    while True:
        with app.app_context():
            try:
                done = retry_missed(app)
                if done:
                    log.info("asked the model again about %d missed rip(s)", done)
            except Exception as e:  # noqa: BLE001 — never kill the loop
                log.warning("retrying missed rips failed: %s", e)
                db.session.rollback()
        time.sleep(RETRY_EVERY_S)


def edit_album(app, album: str, *, name: str | None, artist: str | None) -> list:
    from mutagen.easyid3 import EasyID3
    tracks = Track.query.filter(Track.album == album).all()
    for t in tracks:
        if name:
            t.album = name
        if artist:
            t.artist = artist
        try:
            tags = EasyID3(str(_path(app, t)))
            if name:
                tags["album"] = name
            if artist:
                tags["artist"] = artist
            tags.save()
        except Exception:  # noqa: BLE001 — DB stays authoritative
            pass
    db.session.commit()
    return tracks

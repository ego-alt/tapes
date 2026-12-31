"""Library-side metadata fixes: the model's pass for rips it missed (asked again
in the background), a pass over the whole library for what the rips left missing,
and edits to a whole album (name, artist, cover). Each one writes the file tags
and keeps the DB row (and cover thumbnail) in step."""
import logging
import pathlib
import threading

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


# ---------- the library pass: year, genre, album and disc for what's missing ----------

_enrich_state = {"running": False, "done": 0, "total": 0}


def enrich_state() -> dict:
    """How the library metadata pass is doing, for the app to show."""
    return dict(_enrich_state)


def start_enrich(app) -> bool:
    """Start the library pass in the background when it isn't already running."""
    if _enrich_state["running"]:
        return False
    _enrich_state.update(running=True, done=0, total=0)
    threading.Thread(target=_enrich_run, args=(app,), daemon=True).start()
    return True


def _enrich_run(app):
    try:
        with app.app_context():
            _reconcile_artists(app)
            _fill_missing(app)
    except Exception as e:  # noqa: BLE001 — a bad pass must not take the app down
        log.warning("the library metadata pass failed: %s", e)
        db.session.rollback()
    finally:
        _enrich_state["running"] = False


def _reconcile_artists(app) -> int:
    """Snap artist spellings onto the library's first-seen one when they normalise
    identically — casing and punctuation variants only, never fuzzy — in the rows
    and the files' tags, so the same act stops splitting into two shelves."""
    from mutagen.easyid3 import EasyID3

    from cleaning import _norm_artist

    pairs = db.session.query(Track.id, Track.artist).order_by(Track.id).all()
    seen = []
    for _, artist in pairs:
        if artist and artist not in seen:
            seen.append(artist)
    canonical = {}
    for artist in seen:
        canonical.setdefault(_norm_artist(artist), artist)
    changed = 0
    for tid, artist in pairs:
        target = canonical.get(_norm_artist(artist)) if artist else None
        if not artist or not target or target == artist:
            continue
        t = db.session.get(Track, tid)
        if t is None or t.deleted_at:
            continue
        t.artist = target
        try:
            audio = EasyID3(str(_path(app, t)))
            audio["artist"] = target
            audio.save()
        except Exception:  # noqa: BLE001 — the row stays authoritative
            pass
        changed += 1
    db.session.commit()
    if changed:
        log.info("snapped %d track(s) onto one artist spelling", changed)
    return changed


def _fill_missing(app):
    """Year, genre, album and disc for every track missing them: the file's own
    tags first, then MusicBrainz for the year, then the model. Nothing already
    filled is ever overwritten."""
    candidates = Track.query.filter(
        db.or_(Track.year.is_(None), Track.genre.is_(None),
               Track.album.is_(None), Track.album == "")
    ).order_by(Track.id).all()
    _enrich_state["total"] = len(candidates)
    for n, t in enumerate(candidates, 1):
        try:
            _fill_one(app, t)
        except llm_caller.Unreachable:
            log.info("the model stopped answering the library pass after %d track(s)", n - 1)
            _enrich_state["done"] = n - 1
            break
        except Exception:  # noqa: BLE001 — one bad track never stops the pass
            log.warning("enriching %s failed", t.file_path)
            db.session.rollback()
        db.session.commit()
        _enrich_state["done"] = n


def _fill_one(app, t):
    from scan import _read_tags

    tags = _read_tags(str(_path(app, t)))
    if t.year is None and tags["year"]:
        t.year = tags["year"]
    if t.disc_no is None and tags["disc_no"]:
        t.disc_no = tags["disc_no"]
    if not t.genre and tags["genre"]:
        t.genre = tags["genre"]
    if app.config.get("ART_LOOKUP", True) and t.year is None and t.artist and t.album:
        t.year = _mb_year(t.artist, t.album) or t.year
    if (t.year is None or not t.genre or not t.album) and llm_caller.available():
        _ask_model_for(t)
    _sync_tags(app, t)


def _mb_year(artist, album) -> int | None:
    """The year MusicBrainz gives for a release by this artist and album."""
    try:
        from art import _search_releases
        for rel in _search_releases(artist, album):
            date = rel.get("date") or ""
            if date[:4].isdigit():
                return int(date[:4])
    except Exception:  # noqa: BLE001 — offline or rate-limited: no year, not an error
        pass
    return None


def _ask_model_for(t):
    """The model's answer for what's still missing; only the fields it flags in
    `enriched` are applied, and only where the row is empty."""
    from albums import reconcile_album
    from llm_cleaning import correct_track

    result = correct_track({"filename": pathlib.Path(t.file_path).stem, "title": t.title,
                            "artist": t.artist, "album": t.album or None, "year": t.year})
    if not result:
        return
    if not t.album and result.get("album"):
        existing = [r[0] for r in db.session.query(Track.album).filter(Track.artist == t.artist).distinct()]
        t.album = reconcile_album(result["album"], existing)
    if t.year is None and result.get("year"):
        t.year = result["year"]
    if not t.genre and result.get("genre"):
        t.genre = result["genre"]
    if t.disc_no is None and result.get("disc_no"):
        t.disc_no = result["disc_no"]


def _sync_tags(app, t):
    """The row's year, genre, disc and album also live in the file's tags, so a
    rescan never loses them and other tools see them. Existing tags win."""
    from mutagen.easyid3 import EasyID3

    try:
        audio = EasyID3(str(_path(app, t)))
    except Exception:  # noqa: BLE001 — not an ID3 file; the row keeps its values
        return
    wanted = {"date": str(t.year) if t.year else None,
              "genre": t.genre or None,
              "discnumber": str(t.disc_no) if t.disc_no else None,
              "album": t.album or None}
    changed = False
    for key, value in wanted.items():
        if value and not (audio.get(key) or [None])[0]:
            audio[key] = value
            changed = True
    if changed:
        audio.save()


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

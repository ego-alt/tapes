"""Library-side metadata fixes: the model's pass for rips it missed (asked again
in the background), a pass over the whole library for what the rips left missing,
and edits to a whole album (name, artist, cover). Each one writes the file tags
and keeps the DB row (and cover thumbnail) in step."""
import logging
import pathlib
import threading

import llm_caller
from mutagen.easyid3 import EasyID3

from albums import reconcile_album
from art import _search_releases
from cleaning import _norm_artist
from llm_cleaning import album_facts, correct_track
from models import Track, db
from scan import _read_tags, _write_cover, partial_hash

log = logging.getLogger("tapes.metadata")


def _path(app, track) -> pathlib.Path:
    return pathlib.Path(app.config["MUSIC_DIR"]) / track.file_path


def refresh_from_tags(app, track):
    """Copy title/artist/album from the file's tags back onto the row."""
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

_pass = threading.Lock()
_progress = {"done": 0, "total": 0, "unsure": 0}


def enrich_state() -> dict:
    """How the library metadata pass is doing, for the app to show: tracks done of
    those it took on, and how many are still missing a year or genre after it."""
    return {"running": _pass.locked(), **_progress}


def start_enrich(app) -> bool:
    """Start the library pass in the background unless it's already running."""
    if not _pass.acquire(blocking=False):
        return False
    _progress.update(done=0, total=0, unsure=0)
    threading.Thread(target=_enrich_run, args=(app,), daemon=True).start()
    return True


def _enrich_run(app):
    try:
        with app.app_context():
            _reconcile_artists(app)
            _fill_missing(app)
    except Exception as e:  # noqa: BLE001
        log.warning("the library metadata pass failed: %s", e)
        db.session.rollback()
    finally:
        _pass.release()


def _reconcile_artists(app) -> int:
    """Snap artist spellings onto the library's first-seen one when they normalise
    identically (casing and punctuation, never fuzzy), in the rows and the files'
    tags, so one act stops splitting into two shelves."""
    rows = db.session.query(Track.id, Track.artist).filter(Track.deleted_at.is_(None), Track.artist.isnot(None)) \
        .order_by(Track.id).all()
    canonical = {}
    for _, artist in rows:
        canonical.setdefault(_norm_artist(artist), artist)
    changed = 0
    for tid, artist in rows:
        target = canonical[_norm_artist(artist)]
        if target == artist:
            continue
        t = db.session.get(Track, tid)
        t.artist = target
        _write_tags(app, t, {"artist": target}, replace=True)
        changed += 1
    db.session.commit()
    if changed:
        log.info("snapped %d track(s) onto one artist spelling", changed)
    return changed


def _fill_missing(app):
    """Year, genre, album and disc for every track missing one, never overwriting
    what's filled: each file's own tags, then for each album what its other tracks
    have, MusicBrainz's year and one question to the model; a track without an album
    gets its own question. The model's answers count only where it was certain."""
    tracks = Track.query.filter(Track.deleted_at.is_(None), db.or_(
        Track.year.is_(None), Track.disc_no.is_(None), Track.genre.is_(None), Track.genre == "",
        Track.album.is_(None), Track.album == "")).order_by(Track.id).all()
    _progress["total"] = len(tracks)
    for t in tracks:
        tags = _read_tags(str(_path(app, t)))
        t.year = t.year or tags["year"]
        t.disc_no = t.disc_no or tags["disc_no"]
        t.genre = t.genre or tags["genre"]
    db.session.commit()
    albums, loose = {}, []
    for t in tracks:
        (albums.setdefault((t.artist or "", t.album), []) if t.album else loose).append(t)
    model = llm_caller.available()
    for (artist, album), group in albums.items():
        year = next((t.year for t in group if t.year), None)
        genre = next((t.genre for t in group if t.genre), None)
        if year is None and artist and app.config.get("ART_LOOKUP", True):
            year = _mb_year(artist, album)
        if model and artist and (year is None or not genre):
            try:
                facts = album_facts(artist, album)
                year, genre = year or facts["year"], genre or facts["genre"]
            except llm_caller.Unreachable:
                model = False
        for t in group:
            t.year, t.genre = t.year or year, t.genre or genre
        _settle(app, group)
    for t in loose:
        if model:
            try:
                _ask_model_for(t)
            except llm_caller.Unreachable:
                model = False
        _settle(app, [t])
    _progress["unsure"] = sum(1 for t in tracks if t.year is None or not t.genre)


def _settle(app, tracks):
    """Save what the pass found for these tracks, in their rows and their files' tags."""
    for t in tracks:
        _write_tags(app, t, {"date": t.year and str(t.year), "genre": t.genre,
                             "discnumber": t.disc_no and str(t.disc_no), "album": t.album})
    db.session.commit()
    _progress["done"] += len(tracks)


def _mb_year(artist, album) -> int | None:
    """The year MusicBrainz gives for a release by this artist and album."""
    try:
        dates = ((r.get("date") or "")[:4] for r in _search_releases(artist, album))
        return next((int(d) for d in dates if d.isdigit()), None)
    except Exception:  # noqa: BLE001
        return None


def _ask_model_for(t):
    """The model's album, year, genre and disc for a track without an album; only
    those it was certain of, and only where the row is empty."""
    result = correct_track({"filename": pathlib.Path(t.file_path).stem, "title": t.title,
                            "artist": t.artist, "album": None, "year": t.year})
    if not result:
        return
    if result.get("album"):
        existing = [r[0] for r in db.session.query(Track.album).filter(Track.artist == t.artist).distinct()]
        t.album = reconcile_album(result["album"], existing)
    t.year = t.year or result.get("year")
    t.genre = t.genre or result.get("genre")
    t.disc_no = t.disc_no or result.get("disc_no")


def _write_tags(app, t, values: dict, replace: bool = False):
    """These ID3 tags in the track's file, where they're empty (or all, with `replace`);
    the row stays the record when the file can't take them."""
    try:
        audio = EasyID3(str(_path(app, t)))
        wanted = {k: v for k, v in values.items() if v and (replace or not (audio.get(k) or [None])[0])}
        if wanted:
            audio.update(wanted)
            audio.save()
    except Exception:  # noqa: BLE001
        pass


def edit_album(app, album: str, *, name: str | None, artist: str | None) -> list:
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

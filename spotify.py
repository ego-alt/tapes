"""Bringing in a Spotify export (Account data or Extended streaming history, the
zip or one of its JSON files).

Each song in its playlists and Liked Songs matches a library track on artist and
title, after the cleaning a rip gets (cleaning.py): case, accents, punctuation,
a channel's VEVO or "Official", and anything in brackets, after a dash or after
"feat." set aside, with a near spelling of the title allowed for the same artist.
Each playlist fills a tape in Spotify's order with what matched. What didn't is
wanted: a background pass searches YouTube for a couple at a time (an "Artist -
Topic" upload first), puts the best hit in the rip queue, and slots each song
into its tapes at its Spotify place once its rip lands. Listening history becomes
plays of the songs it matched, so radio starts out knowing your taste. Importing
again merges: songs and tapes are matched by name, each tape is set to its
playlist as it is now, and plays already counted aren't counted twice.
"""
import json
import re
import time
import zipfile
from datetime import UTC, datetime

import search
import youtube
from cleaning import _FEAT, _TITLE_SPLIT, _norm_artist
from downloader import enqueue
from models import LIBRARY_ORDER, DownloadJob, Play, Playlist, PlaylistTrack, SpotifyList, SpotifySong, Track, db

PART_LIMIT = 256 * 1024 * 1024   # bytes in one of the export's files; years of history are tens of MB
READ = re.compile(r"(^|/)(playlist\d*|yourlibrary|streaming_?history[^/]*)\.json$", re.IGNORECASE)
MIN_PLAY_MS = 30_000             # a play shorter than this was skipped, not listened to
RIPPING_AT_ONCE = 2              # each person's wanted songs in the rip queue at a time
NEAR = 0.8                       # how close a title must score for the same artist (search.score)
WANTED_EVERY_S = 60


def _artist(artist: str) -> str:
    return re.sub(r"^official", "", _norm_artist(artist))


def _title(title: str) -> str:
    t = _FEAT.sub("", re.sub(r"\s*[(\[].*?[)\]]", "", title))
    split = _TITLE_SPLIT.match(t)
    return " ".join(search.words(split.group(1) if split else t) or search.words(title))


def song_key(artist: str, title: str) -> str:
    return f"{_artist(artist)}|{_title(title)}"


def _song(d) -> dict | None:
    """Artist, title and album from any of the export's shapes, or None."""
    if not isinstance(d, dict):
        return None
    title = d.get("trackName") or d.get("track") or d.get("master_metadata_track_name")
    artist = d.get("artistName") or d.get("artist") or d.get("master_metadata_album_artist_name")
    album = d.get("albumName") or d.get("album") or d.get("master_metadata_album_album_name")
    if not (isinstance(title, str) and isinstance(artist, str) and title.strip() and artist.strip()):
        return None
    album = album.strip() if isinstance(album, str) else None
    return {"artist": artist.strip(), "title": title.strip(), "album": album}


def _played(d) -> dict | None:
    song = _song(d)
    if song is None:
        return None
    when, ms = d.get("ts") or d.get("endTime"), d.get("ms_played", d.get("msPlayed"))
    if not isinstance(when, str) or not isinstance(ms, int) or ms < MIN_PLAY_MS:
        return None
    try:
        at = datetime.fromisoformat(when)
    except ValueError:
        return None
    return {**song, "at": (at if at.tzinfo else at.replace(tzinfo=UTC)).astimezone(UTC)}


def _documents(upload):
    """The export's playlist, library and history files, parsed one at a time."""
    if not zipfile.is_zipfile(upload):
        upload.seek(0)
        yield json.load(upload)
        return
    with zipfile.ZipFile(upload) as z:
        for m in z.infolist():
            if READ.search(m.filename):
                if m.file_size > PART_LIMIT:
                    raise ValueError(f"{m.filename} is too large to read.")
                yield json.loads(z.read(m))


def parse(upload) -> tuple[list[tuple[str, list[dict]]], list[dict]]:
    """The playlists (Liked Songs among them) as (name, songs), and the plays."""
    lists, history = [], []
    for doc in _documents(upload):
        if isinstance(doc, dict) and isinstance(doc.get("playlists"), list):
            for pl in doc["playlists"]:
                items = [_song(i.get("track")) for i in pl.get("items") or [] if isinstance(i, dict)]
                lists.append((str(pl.get("name") or "Spotify playlist").strip(), [s for s in items if s]))
        elif isinstance(doc, dict) and isinstance(doc.get("tracks"), list):
            lists.append(("Liked Songs", [s for s in map(_song, doc["tracks"]) if s]))
        elif isinstance(doc, list):
            history += [p for p in map(_played, doc) if p]
    return lists, history


class _Library:
    """The library's tracks by artist, then title; near spellings of the title allowed."""

    def __init__(self):
        self.by_artist, self.found = {}, {}
        for r in db.session.query(Track.id, Track.artist, Track.title).filter(Track.artist.isnot(None)):
            self.by_artist.setdefault(_artist(r.artist), {}).setdefault(_title(r.title), r.id)

    def find(self, artist: str, title: str) -> int | None:
        if (artist, title) not in self.found:
            tracks, base = self.by_artist.get(_artist(artist), {}), _title(title)
            best = max(((search.score(base.split(), t), tid) for t, tid in tracks.items()), default=(0, None))
            self.found[artist, title] = tracks.get(base) or (best[1] if best[0] >= NEAR else None)
        return self.found[artist, title]


def import_export(user_id: int, upload) -> None:
    """Bring in an export (a file object): songs, tapes and plays. Raises ValueError when it isn't one."""
    try:
        lists, history = parse(upload)
    except (zipfile.BadZipFile, UnicodeDecodeError, json.JSONDecodeError) as e:
        raise ValueError("That file couldn't be read as a Spotify export.") from e
    if not lists and not history:
        raise ValueError("That isn't a Spotify export: give the zip Spotify sent, or the JSON files in it.")
    library = _Library()
    songs = {s.key: s for s in SpotifySong.query.filter_by(user_id=user_id)}
    for name, items in lists:
        mine = []
        for item in items:
            key = song_key(item["artist"], item["title"])
            if key not in songs:
                songs[key] = SpotifySong(user_id=user_id, key=key, **item)
                db.session.add(songs[key])
            songs[key].track_id = songs[key].track_id or library.find(item["artist"], item["title"])
            mine.append(songs[key])
        db.session.flush()
        sl = SpotifyList.query.filter_by(user_id=user_id, name=name).first() or SpotifyList(user_id=user_id, name=name)
        sl.songs = json.dumps(list(dict.fromkeys(s.id for s in mine)))
        db.session.add(sl)
        _fill(sl)
    _add_plays(user_id, library, history)
    db.session.commit()


def _add_plays(user_id: int, library: _Library, history: list[dict]) -> None:
    if not history:
        return
    counted = set(db.session.query(Play.track_id, Play.played_at).filter(
        Play.user_id == user_id, Play.played_at >= min(p["at"] for p in history)))
    new = {(tid, p["at"]) for p in history if (tid := library.find(p["artist"], p["title"]))} - counted
    db.session.add_all(Play(user_id=user_id, track_id=tid, played_at=at) for tid, at in new)


def _tape(sl: SpotifyList) -> Playlist:
    """The list's tape, made when it has none: its name, with "(Spotify)" when you have a tape by that name."""
    tape = db.session.get(Playlist, sl.playlist_id) if sl.playlist_id else None
    if tape is None:
        taken = Playlist.query.filter(Playlist.user_id == sl.user_id, db.func.lower(Playlist.name) == sl.name.lower())
        tape = Playlist(user_id=sl.user_id, name=f"{sl.name} (Spotify)" if taken.first() else sl.name)
        db.session.add(tape)
        db.session.flush()
        sl.playlist_id = tape.id
    return tape


def _fill(sl: SpotifyList) -> None:
    """The list's tape set to what of it has matched or been ripped, in Spotify's order."""
    tape, ids = _tape(sl), json.loads(sl.songs)
    tracks = dict(db.session.query(SpotifySong.id, SpotifySong.track_id).filter(
        SpotifySong.id.in_(ids), SpotifySong.track_id.isnot(None)))
    PlaylistTrack.query.filter_by(playlist_id=tape.id).delete()
    order = dict.fromkeys(tracks[i] for i in ids if i in tracks)
    db.session.add_all(PlaylistTrack(playlist_id=tape.id, track_id=t, position=n) for n, t in enumerate(order))


def _place(song: SpotifySong, found: set[int]) -> None:
    """A wanted song has landed: into each of its tapes, after the songs Spotify has before it there."""
    for sl in SpotifyList.query.filter_by(user_id=song.user_id):
        ids = json.loads(sl.songs)
        if song.id in ids:
            tape = _tape(sl)
            at = sum(1 for i in ids[:ids.index(song.id)] if i in found)
            (PlaylistTrack.query.filter(PlaylistTrack.playlist_id == tape.id, PlaylistTrack.position >= at)
             .update({PlaylistTrack.position: PlaylistTrack.position + 1}))
            db.session.add(PlaylistTrack(playlist_id=tape.id, track_id=song.track_id, position=at))


def wanted_pass() -> None:
    """Songs whose rips have landed join their tapes; then YouTube is searched for the next
    wanted songs and their rips queued, RIPPING_AT_ONCE for each person."""
    landed = (db.session.query(SpotifySong, DownloadJob.track_id)
              .join(DownloadJob, SpotifySong.job_id == DownloadJob.id)
              .filter(SpotifySong.track_id.is_(None), DownloadJob.track_id.isnot(None)).all())
    for song, track_id in landed:
        song.track_id = track_id
        found = {i for (i,) in db.session.query(SpotifySong.id).filter(
            SpotifySong.user_id == song.user_id, SpotifySong.track_id.isnot(None))}
        _place(song, found)
    db.session.commit()
    ripping = dict(db.session.query(SpotifySong.user_id, db.func.count()).join(
        DownloadJob, SpotifySong.job_id == DownloadJob.id).filter(
        DownloadJob.status.in_(("queued", "running"))).group_by(SpotifySong.user_id))
    for song in SpotifySong.query.filter_by(track_id=None, job_id=None, missing=False).order_by(SpotifySong.id):
        if ripping.get(song.user_id, 0) >= RIPPING_AT_ONCE:
            continue
        hits = youtube.search(f"{song.artist} {song.title}", limit=5)
        if hits is None:
            return
        best = next((r for r in hits if r["channel"].endswith(" - Topic")), hits[0] if hits else None)
        song.missing = best is None
        if best is not None:
            job = DownloadJob(user_id=song.user_id, url=best["url"], status="queued")
            db.session.add(job)
            db.session.flush()
            song.job_id = job.id
            ripping[song.user_id] = ripping.get(song.user_id, 0) + 1
        db.session.commit()
        if best is not None:
            enqueue(song.job_id)


def wanted_loop(app) -> None:
    """Background: a wanted_pass every WANTED_EVERY_S."""
    while True:
        with app.app_context():
            try:
                wanted_pass()
            except Exception as e:  # noqa: BLE001
                app.logger.warning("the Spotify wanted pass failed: %s", e)
                db.session.rollback()
        time.sleep(WANTED_EVERY_S)


def summary(user_id: int) -> dict:
    """What the imports brought: each tape and how much of it was found, the songs still
    wanted (ripping, or not found when YouTube had nothing good), and the songs found."""
    songs = db.session.query(SpotifySong.id, SpotifySong.artist, SpotifySong.title, SpotifySong.track_id,
                             SpotifySong.missing, DownloadJob.status).outerjoin(
        DownloadJob, SpotifySong.job_id == DownloadJob.id).filter(SpotifySong.user_id == user_id).all()
    found = {s.id for s in songs if s.track_id}
    tapes = [{"name": sl.name, "playlist_id": sl.playlist_id, "total": len(ids), "found": len(found.intersection(ids))}
             for sl in SpotifyList.query.filter_by(user_id=user_id).order_by(SpotifyList.name)
             for ids in [json.loads(sl.songs)]]

    def status(s):
        return "not found" if s.missing or s.status == "error" else "ripping" if s.status else "wanted"

    tracks = Track.query.filter(Track.id.in_({s.track_id for s in songs if s.track_id})).order_by(*LIBRARY_ORDER)
    return {"songs": len(songs), "tapes": tapes,
            "wanted": [{"artist": s.artist, "title": s.title, "status": status(s)} for s in songs if not s.track_id],
            "matched": [t.to_dict() for t in tracks]}

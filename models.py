from datetime import UTC, datetime

from flask_login import UserMixin
from flask_sqlalchemy import SQLAlchemy
from sqlalchemy import DateTime, event
from sqlalchemy.orm import Session, with_loader_criteria
from sqlalchemy.sql import func
from sqlalchemy.types import TypeDecorator

db = SQLAlchemy()


def utcnow() -> datetime:
    """Now, as aware UTC: the one clock every timestamp is taken from."""
    return datetime.now(UTC)


class UtcDateTime(TypeDecorator):
    """A moment stored as naive UTC (SQLite keeps no zone, and its own
    CURRENT_TIMESTAMP defaults are UTC) and always read back as aware UTC, so
    code never mixes the two and isoformat() ends in +00:00, which browsers
    read correctly. Every timestamp column uses it (tests/test_timestamps.py)."""

    impl = DateTime
    cache_ok = True

    def process_bind_param(self, value, dialect):
        if value is None:
            return None
        if value.tzinfo is None:
            raise ValueError("UtcDateTime needs an aware datetime, not a naive one")
        return value.astimezone(UTC).replace(tzinfo=None)

    def process_result_value(self, value, dialect):
        if value is None:
            return None
        return value.replace(tzinfo=UTC) if value.tzinfo is None else value.astimezone(UTC)


class User(UserMixin, db.Model):
    __tablename__ = "users"

    id = db.Column(db.Integer, primary_key=True)
    username = db.Column(db.String, unique=True, nullable=False)
    password_hash = db.Column(db.String)
    created_at = db.Column(UtcDateTime, server_default=func.now())


class Track(db.Model):
    __tablename__ = "tracks"

    id = db.Column(db.Integer, primary_key=True)
    # Relative to MUSIC_DIR — also used as the X-Accel-Redirect suffix.
    file_path = db.Column(db.String, unique=True, nullable=False)
    file_hash = db.Column(db.String, index=True)
    title = db.Column(db.String, nullable=False)
    artist = db.Column(db.String, index=True)
    album = db.Column(db.String, index=True)
    # Original source (e.g. the YouTube URL the track was ripped from); NULL for
    # files added outside the ripper. Indexed for the re-rip exact-match dedup.
    source_url = db.Column(db.String, index=True)
    # Set when a rip's model pass couldn't be asked (not set up, off or busy), so
    # it's asked again in the background (metadata_ops.retry_missed).
    needs_llm = db.Column(db.Boolean, default=False)
    # Chromaprint acoustic fingerprint (raw sub-fingerprints) for local content
    # dedup — same recording from any URL. NULL until fingerprinted.
    fingerprint = db.Column(db.Text)
    track_no = db.Column(db.Integer)
    # Release metadata, filled at rip time (downloader._album_tags) and by the
    # library pass (metadata_ops.enrich_backlog); scan.py keeps rows in step
    # with the files' tags.
    year = db.Column(db.Integer)
    disc_no = db.Column(db.Integer)
    genre = db.Column(db.String)
    duration_s = db.Column(db.Float)
    bitrate = db.Column(db.Integer)
    size_bytes = db.Column(db.Integer)
    has_cover = db.Column(db.Boolean, default=False)
    # Loudness (EBU R128) and gapless info, measured once (audio_analysis.py).
    # The player levels volume with them and joins songs without a gap.
    # audio_analyzed_at is set even when a measurement fails, so a bad file
    # isn't retried on every run.
    loudness_lufs = db.Column(db.Float)
    true_peak_db = db.Column(db.Float)
    album_loudness_lufs = db.Column(db.Float)
    album_peak_db = db.Column(db.Float)
    sample_rate = db.Column(db.Integer)
    enc_delay = db.Column(db.Integer)
    enc_padding = db.Column(db.Integer)
    audio_samples = db.Column(db.Integer)
    audio_analyzed_at = db.Column(UtcDateTime)
    mtime = db.Column(db.Float)
    added_at = db.Column(UtcDateTime, server_default=func.now())
    # Set while the track sits in the trash (file under MUSIC_DIR/.trash/);
    # every query hides it unless run with execution_options(include_deleted=True).
    deleted_at = db.Column(UtcDateTime, index=True)

    def to_dict(self):
        return {
            "id": self.id,
            "title": self.title,
            "artist": self.artist or "",
            "album": self.album or "",
            "track_no": self.track_no,
            "year": self.year,
            "disc": self.disc_no,
            "genre": self.genre or "",
            "duration": self.duration_s or 0,
            "has_cover": bool(self.has_cover),
            "source_url": self.source_url or "",
            # For the player: volume levelling and gapless joins (null = unknown).
            "lufs": self.loudness_lufs,
            "peak": self.true_peak_db,
            "album_lufs": self.album_loudness_lufs,
            "album_peak": self.album_peak_db,
            "gapless": ({"rate": self.sample_rate, "delay": self.enc_delay,
                         "padding": self.enc_padding, "samples": self.audio_samples}
                        if self.audio_samples else None),
        }


# The library's own order: by artist (none last), album, track number, title.
LIBRARY_ORDER = (Track.artist.is_(None), Track.artist, Track.album, Track.track_no, Track.title)


@event.listens_for(Session, "do_orm_execute")
def _hide_trashed(state):
    """Trashed tracks and tapes are invisible to every ORM query — shelves,
    counts, albums, artists, streaming, dedup — unless a caller opts in with
    execution_options(include_deleted=True) (scan, restore, purge)."""
    if state.is_select and not state.execution_options.get("include_deleted", False):
        state.statement = state.statement.options(
            with_loader_criteria(Track, Track.deleted_at.is_(None), include_aliases=True),
            with_loader_criteria(Playlist, Playlist.deleted_at.is_(None), include_aliases=True))


def distinct_artists():
    """Distinct non-empty artist spellings, earliest-seen first — the candidate
    list for canonical-artist snapping (see cleaning.reconcile_artist). Ordering
    by first appearance makes first-seen the canonical spelling."""
    rows = (db.session.query(Track.artist, func.min(Track.id).label("seen"))
            .filter(Track.artist.isnot(None), Track.artist != "")
            .group_by(Track.artist).order_by("seen").all())
    return [r[0] for r in rows]


class Playlist(db.Model):
    __tablename__ = "playlists"

    id = db.Column(db.Integer, primary_key=True)
    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), nullable=False, index=True)
    name = db.Column(db.String, nullable=False)
    created_at = db.Column(UtcDateTime, server_default=func.now())
    # Set while the tape sits in the trash; hidden like trashed tracks.
    deleted_at = db.Column(UtcDateTime, index=True)


class PlaylistTrack(db.Model):
    __tablename__ = "playlist_tracks"

    id = db.Column(db.Integer, primary_key=True)
    playlist_id = db.Column(db.Integer, db.ForeignKey("playlists.id"), nullable=False, index=True)
    track_id = db.Column(db.Integer, db.ForeignKey("tracks.id"), nullable=False)
    position = db.Column(db.Integer, nullable=False, default=0)


class Play(db.Model):
    __tablename__ = "plays"

    id = db.Column(db.Integer, primary_key=True)
    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), nullable=False, index=True)
    track_id = db.Column(db.Integer, db.ForeignKey("tracks.id"), nullable=False)
    played_at = db.Column(UtcDateTime, server_default=func.now(), index=True)


class PlaybackSession(db.Model):
    """The deck's 'now playing' snapshot, one row per (user, context). Keying by
    context — 'music' | 'podcast' — keeps the two from clobbering each other; the
    most-recently-updated row is the one to restore on reload (no separate pointer).

    queue_json holds ids (track ids for music, episode ids for podcast); the items
    are hydrated on read. position_s is the music playhead — podcast resume is read
    from Episode.position_s (the per-item source of truth), not duplicated here."""
    __tablename__ = "playback_sessions"

    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), primary_key=True)
    context = db.Column(db.String, primary_key=True)  # music | podcast
    queue_json = db.Column(db.Text)
    cursor = db.Column(db.Integer, default=0)
    position_s = db.Column(db.Float, default=0)
    updated_at = db.Column(UtcDateTime, server_default=func.now(), onupdate=func.now())


class Show(db.Model):
    """A podcast subscription — an RSS feed or a YouTube channel/playlist. Per-user
    (mirrors Playlist), so each household member curates their own shows."""
    __tablename__ = "shows"

    id = db.Column(db.Integer, primary_key=True)
    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), nullable=False, index=True)
    title = db.Column(db.String, nullable=False)
    source_type = db.Column(db.String, nullable=False)  # rss | youtube
    source_url = db.Column(db.String, nullable=False)  # feed/channel/playlist URL ("" = manual)
    # Linked YouTube channel: when set, future single videos from this channel
    # auto-file into this show instead of landing in Unsorted episodes.
    channel_id = db.Column(db.String, index=True)
    description = db.Column(db.Text)
    has_image = db.Column(db.Boolean, default=False)     # cover cached at shows/<id>.jpg
    created_at = db.Column(UtcDateTime, server_default=func.now())
    last_refreshed_at = db.Column(UtcDateTime)


class Episode(db.Model):
    """One podcast episode. Catalogued from the feed as metadata first (status
    'new'); the audio is fetched on demand the first time it's played
    (download-on-play). Per-user, so resume position / played live right here."""
    __tablename__ = "episodes"

    @classmethod
    def visible(cls, user_id):
        """The user's episodes, less those hidden from their shows."""
        return cls.query.filter_by(user_id=user_id).filter(cls.hidden_at.is_(None))

    id = db.Column(db.Integer, primary_key=True)
    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), nullable=False, index=True)
    # Null = a "loose" episode (a one-off video, not part of a subscribed show).
    show_id = db.Column(db.Integer, db.ForeignKey("shows.id"), nullable=True, index=True)
    # Stable per-show key for refresh dedup: RSS guid, or the YouTube video id.
    guid = db.Column(db.String, index=True)
    title = db.Column(db.String, nullable=False)
    # Enclosure URL (rss) or watch URL (youtube) — what we download from.
    source_url = db.Column(db.String, nullable=False)
    source_type = db.Column(db.String, nullable=False)  # rss | youtube
    # YouTube channel of this video, captured at add time so a loose episode can be
    # assigned to a show and that channel linked for future auto-routing.
    channel_id = db.Column(db.String)
    # Relative to MUSIC_DIR (under the reserved _podcasts/ subdir); null until fetched.
    file_path = db.Column(db.String)
    status = db.Column(
        db.String, nullable=False, default="new"
    )  # new|downloading|ready (a failed download goes back to new)
    duration_s = db.Column(db.Float)
    description = db.Column(db.Text)
    published_at = db.Column(UtcDateTime, index=True)
    added_at = db.Column(UtcDateTime, server_default=func.now())
    # Per-user playback state (episodes are already per-user — no separate table).
    position_s = db.Column(db.Float, default=0)
    played = db.Column(db.Boolean, default=False, index=True)
    # Hidden from a followed show's list. The row stays, so a refresh doesn't
    # bring the episode back as new.
    hidden_at = db.Column(UtcDateTime, nullable=True)

    def to_dict(self):
        return {
            "id": self.id,
            "kind": "episode",
            "show_id": self.show_id,
            "title": self.title,
            "status": self.status,
            "duration": self.duration_s or 0,
            "position": self.position_s or 0,
            "played": bool(self.played),
            "published_at": self.published_at.isoformat(timespec="seconds") if self.published_at else None,
            "source_url": self.source_url or "",
            "source_type": self.source_type,
            "has_cover": True,  # cover endpoint falls back to the show image
        }


class DownloadJob(db.Model):
    __tablename__ = "download_jobs"

    id = db.Column(db.Integer, primary_key=True)
    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), nullable=False, index=True)
    url = db.Column(db.String, nullable=False)
    status = db.Column(db.String, nullable=False, default="queued")  # queued|running|done|error
    progress = db.Column(db.Float, default=0)
    message = db.Column(db.String)
    kind = db.Column(db.String, nullable=False, default="music")  # music | podcast
    track_id = db.Column(db.Integer, db.ForeignKey("tracks.id"))
    playlist_id = db.Column(db.Integer, db.ForeignKey("playlists.id"), nullable=True)
    # The YouTube playlist this came from, as JSON {"id", "title", "owner"}, and
    # its position there: what albums.album_from_playlist reads at rip time.
    source_playlist = db.Column(db.Text)
    playlist_index = db.Column(db.Integer)
    episode_id = db.Column(db.Integer, db.ForeignKey("episodes.id"), nullable=True)
    created_at = db.Column(UtcDateTime, server_default=func.now(), index=True)
    # What came of it, for the panel: added | exists | duplicate | error, or
    # hidden (an episode hidden before its download finished; dismissed).
    outcome = db.Column(db.String)
    finished_at = db.Column(UtcDateTime, index=True)
    dismissed = db.Column(db.Boolean, default=False)

    def to_dict(self):
        track = db.session.get(Track, self.track_id) if self.track_id else None
        return {
            "id": self.id,
            "url": self.url,
            "status": self.status,
            "progress": round(self.progress or 0, 1),
            "message": self.message or "",
            "kind": self.kind,
            "track_id": self.track_id,
            "playlist_id": self.playlist_id,
            "episode_id": self.episode_id,
            "outcome": self.outcome,
            "track": track.to_dict() if track else None,
        }


class SpotifySong(db.Model):
    """A song from a Spotify export: the library track it matched or was ripped
    into, or the rip fetching it, or that YouTube had nothing for it."""
    __tablename__ = "spotify_songs"
    __table_args__ = (db.UniqueConstraint("user_id", "key"),)

    id = db.Column(db.Integer, primary_key=True)
    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), nullable=False, index=True)
    key = db.Column(db.String, nullable=False)   # spotify.song_key(artist, title)
    artist = db.Column(db.String, nullable=False)
    title = db.Column(db.String, nullable=False)
    album = db.Column(db.String)
    track_id = db.Column(db.Integer, db.ForeignKey("tracks.id"))
    job_id = db.Column(db.Integer, db.ForeignKey("download_jobs.id"), index=True)
    missing = db.Column(db.Boolean, default=False, nullable=False)


class SpotifyList(db.Model):
    """A Spotify playlist (or Liked Songs) and the tape it fills, in Spotify's order."""
    __tablename__ = "spotify_lists"
    __table_args__ = (db.UniqueConstraint("user_id", "name"),)

    id = db.Column(db.Integer, primary_key=True)
    user_id = db.Column(db.Integer, db.ForeignKey("users.id"), nullable=False, index=True)
    name = db.Column(db.String, nullable=False)
    playlist_id = db.Column(db.Integer, db.ForeignKey("playlists.id"))
    songs = db.Column(db.Text, nullable=False, default="[]")   # SpotifySong ids, in order

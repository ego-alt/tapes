"""The fixed library the parity session runs on: real tags, albums, singles, tapes,
plays spread over the last weeks, a podcast show with episodes, a loose episode."""
import io
import pathlib
from datetime import timedelta

from mutagen.id3 import ID3, TALB, TCON, TDRC, TIT2, TPE1, TRCK
from PIL import Image

from models import Episode, Play, Playlist, PlaylistTrack, Show, Track, User, db

SONGS = [   # title, artist, album, track no, year, genre, seconds
    ("Intro", "alt-J", "An Awesome Wave", 1, 2012, "Indie", 72.5),
    ("Tessellate", "alt-J", "An Awesome Wave", 4, 2012, "Indie", 182.0),
    ("Breezeblocks", "alt-J", "An Awesome Wave", 5, 2012, "Indie", 226.4),
    ("Matilda", "alt-J", "An Awesome Wave", 9, 2012, "Indie", 228.1),
    ("Holocene", "Bon Iver", "Bon Iver, Bon Iver", 3, 2011, "Folk", 336.9),
    ("Towers", "Bon Iver", "Bon Iver, Bon Iver", 5, 2011, "Folk", 188.2),
    ("Skinny Love", "Bon Iver", "For Emma, Forever Ago", 2, 2007, "Folk", 238.0),
    ("Re: Stacks", "Bon Iver", "For Emma, Forever Ago", 9, 2007, "Folk", 401.3),
    ("The Night We Met", "Lord Huron", "Strange Trails", 14, 2015, "Folk", 208.4),
    ("Ends of the Earth", "Lord Huron", "Lonesome Dreams", 1, 2012, "Folk", 284.0),
    ("Someone Like You", "Adele", "21", 11, 2011, "Pop", 285.2),
    ("Rolling in the Deep", "Adele", "21", 1, 2011, "Pop", 228.3),
    ("Youth", "Troye Sivan", "Blue Neighbourhood", 2, 2015, "Pop", 185.7),
    ("Runaway", "AURORA", None, None, 2015, "Pop", 248.0),
    ("Good for You", "Selena Gomez", None, None, 2015, "Pop", 221.1),
    ("無條件", "陳奕迅", None, None, 2015, "Mandopop", 258.6),
    ("Photograph", "Ed Sheeran", "x", 6, 2014, "Pop", 258.9),
    ("Wicked Game (Cover)", "Jack & Daisy", None, None, None, None, 199.0),
    ("Anything", "Phoebe Bridgers", None, None, 2017, None, 190.0),
    ("Untitled", None, None, None, None, None, 61.0),
]


def picture(colour, size=64, fmt="JPEG"):
    """A plain square picture: the same bytes every run."""
    buf = io.BytesIO()
    Image.new("RGB", (size, size), colour).save(buf, fmt)
    return buf.getvalue()


def build(app, now):
    covers = pathlib.Path(app.config["COVER_DIR"])
    (covers / "shows").mkdir(parents=True, exist_ok=True)
    music = pathlib.Path(app.config["MUSIC_DIR"])
    music.mkdir(parents=True, exist_ok=True)
    user = User(username="local")
    db.session.add(user)
    db.session.flush()
    tracks = []
    for i, (title, artist, album, no, year, genre, secs) in enumerate(SONGS, 1):
        rel = f"{artist or 'Unknown'}/{album or 'Singles'}/{i:02d} {title}.mp3".replace(":", "")
        path = music / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"\xff\xfb\x90\x00" + bytes(range(256)) * 8)
        tags = ID3()
        tags.add(TIT2(encoding=3, text=title))
        for frame, value in ((TPE1, artist), (TALB, album), (TRCK, no), (TDRC, year), (TCON, genre)):
            if value is not None:
                tags.add(frame(encoding=3, text=str(value)))
        tags.save(path)
        t = Track(file_path=rel, title=title, artist=artist, album=album, track_no=no, year=year,
                  genre=genre, duration_s=secs, bitrate=320000, size_bytes=path.stat().st_size,
                  added_at=now - timedelta(days=60 - i), mtime=1764590400.0 + i,
                  loudness_lufs=-9.0 - i / 10, true_peak_db=-0.5, sample_rate=44100,
                  has_cover=i <= 4, file_hash=f"hash{i:02d}")
        if i <= 4:
            (covers / f"hash{i:02d}.jpg").write_bytes(picture((40 * i, 90, 160)))
        db.session.add(t)
        tracks.append(t)
    db.session.flush()
    for name, picks, day in (("Late night", [5, 7, 9, 1], 20), ("Run", [12, 13, 15, 17, 3], 10), ("Empty", [], 2)):
        p = Playlist(user_id=user.id, name=name, created_at=now - timedelta(days=day))
        db.session.add(p)
        db.session.flush()
        for pos, idx in enumerate(picks, 1):
            db.session.add(PlaylistTrack(playlist_id=p.id, track_id=tracks[idx - 1].id, position=pos))
    for k, idx in enumerate([3, 3, 5, 9, 1, 12, 3, 7, 16, 9, 2, 3, 11, 5, 17, 19, 4, 8]):
        db.session.add(Play(user_id=user.id, track_id=tracks[idx - 1].id, played_at=now - timedelta(hours=7 * k + 1)))
    show = Show(user_id=user.id, title="The Daily Tape", source_type="rss", source_url="https://example.com/feed.xml",
                description="A show about tapes.", created_at=now - timedelta(days=30),
                last_refreshed_at=now - timedelta(hours=3), has_image=True)
    db.session.add(show)
    db.session.flush()
    (covers / "shows" / f"{show.id}.jpg").write_bytes(picture((200, 120, 30)))
    for n in range(1, 5):
        db.session.add(Episode(user_id=user.id, show_id=show.id, guid=f"ep-{n}", title=f"Episode {n}",
                               source_url=f"https://example.com/ep{n}.mp3", source_type="rss", status="new",
                               duration_s=1800.0 + n, description=f"Number {n}.",
                               published_at=now - timedelta(days=10 - n), added_at=now - timedelta(days=10 - n),
                               position_s=120.0 if n == 3 else 0, played=n == 1))
    db.session.add(Episode(user_id=user.id, show_id=None, guid="loose-1", title="A loose video",
                           source_url="https://www.youtube.com/watch?v=abc", source_type="youtube",
                           channel_id="UC123", status="new", duration_s=600.0,
                           published_at=now - timedelta(days=1), added_at=now - timedelta(days=1)))
    db.session.commit()

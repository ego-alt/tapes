"""Whole-library search: songs, albums, artists, shows and episodes, ranked by
how well every word of the query matches. A word counts when it is a field's
word, starts one, or is a typo or two away from one, after accents, case and
punctuation are set aside. The library is small enough to rank in Python: each
kind ranks bare rows, and only the page returned is loaded and serialised."""
import re
from functools import lru_cache

from albums import album_rows, artist_rows
from cleaning import fold
from models import LIBRARY_ORDER, Episode, Show, Track, db

FIRST = {"artists": 3, "albums": 3, "songs": 5, "shows": 3, "episodes": 3}
KINDS = tuple(FIRST)
PAGE = 50


@lru_cache(maxsize=1 << 16)
def words(text: str | None) -> tuple[str, ...]:
    """A field's words, folded; remembered, since the same titles are searched keystroke after keystroke."""
    return tuple(re.findall(r"[0-9a-z]+|[^\x00-\x7f\W]", fold(text).casefold()))


def _distance(a: str, b: str, most: int) -> int:
    """Edits (with swaps of neighbours) from a to b, or most + 1 once past most."""
    if abs(len(a) - len(b)) > most:
        return most + 1
    prev2, prev = None, list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        row = [i]
        for j, cb in enumerate(b, 1):
            row.append(min(prev[j] + 1, row[j - 1] + 1, prev[j - 1] + (ca != cb)))
            if prev2 and i > 1 and j > 1 and ca == b[j - 2] and a[i - 2] == cb:
                row[j] = min(row[j], prev2[j - 2] + 1)
        if min(row) > most:
            return most + 1
        prev2, prev = prev, row
    return prev[-1]


@lru_cache(maxsize=1 << 18)
def _match(q: str, w: str) -> float:
    """How a query word matches a field word: 1 itself, 0.8 its start, 0.5 a typo or two away, else 0.
    Remembered: a library's words are few, and the pairs repeat across every row and keystroke."""
    if w == q:
        return 1.0
    if w.startswith(q):
        return 0.8
    most = 0 if len(q) < 4 else 1 if len(q) < 7 else 2
    return 0.5 if most and (_distance(q, w, most) <= most or _distance(q, w[:len(q)], most) <= most) else 0.0


def _word_score(q: str, field: tuple[str, ...]) -> float:
    return max(map(_match, [q] * len(field), field), default=0.0)


def score(query: list[str], *fields: str | None) -> float:
    """How well every query word matches these fields, weighted to the first; 0 when one doesn't."""
    split = [words(f) for f in fields]
    total = 0.0
    for q in query:
        best = max((_word_score(q, f) * (1.0 if i == 0 else 0.9) for i, f in enumerate(split)), default=0.0)
        if not best:
            return 0.0
        total += best
    return total / len(query) if query else 0.0


def _rank(query: list[str], rows: list, fields) -> list:
    scored = [(score(query, *fields(r)), r) for r in rows]
    return [r for s, r in sorted((x for x in scored if x[0]), key=lambda x: -x[0])]


def _by_ids(model, rows):
    ids = [r.id for r in rows]
    found = {m.id: m for m in model.query.filter(model.id.in_(ids))}
    return [found[i] for i in ids]


def _song_rows(uid=None):
    return db.session.query(Track.id, Track.title, Track.artist, Track.album).order_by(*LIBRARY_ORDER).all()


def _episode_rows(uid):
    return (db.session.query(Episode.id, Episode.title, Show.title.label("show"))
            .outerjoin(Show, Episode.show_id == Show.id)
            .filter(Episode.id.in_(Episode.visible(uid).with_entities(Episode.id))).all())


# Each kind: its rows, the fields a query is matched against, and how a page of them is sent.
KIND = {
    "artists": (lambda uid: artist_rows(), lambda r: (r["name"],), list),
    "albums": (lambda uid: album_rows(), lambda r: (r["name"], r["artist"]), list),
    "songs": (_song_rows, lambda r: (r.title, r.artist, r.album),
              lambda rows: [t.to_dict() for t in _by_ids(Track, rows)]),
    "shows": (lambda uid: Show.query.filter_by(user_id=uid).all(), lambda s: (s.title,),
              lambda shows: [{"id": s.id, "title": s.title, "has_image": bool(s.has_image),
                              "source_type": s.source_type} for s in shows]),
    "episodes": (_episode_rows, lambda r: (r.title, r.show),
                 lambda rows: [{**e.to_dict(), "show": r.show or ""}
                               for r, e in zip(rows, _by_ids(Episode, rows), strict=True)]),
}


def song_ids(text: str) -> list[int]:
    """Ids of the songs matching every word, best first, ties in library order."""
    rows, fields, _ = KIND["songs"]
    return [r.id for r in _rank(words(text), rows(), fields)]


def search(text: str, uid: int, kind: str | None = None, offset: int = 0) -> dict:
    """The first few of each kind with their totals, or one kind's page from offset."""
    query, out = words(text), {}
    for k in (kind,) if kind else KINDS:
        rows, fields, send = KIND[k]
        found = _rank(query, rows(uid), fields) if query else []
        start, size = (offset, PAGE) if kind else (0, FIRST[k])
        out[k] = {"items": send(found[start:start + size]), "total": len(found)}
    return out

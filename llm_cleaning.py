"""LLM-assisted metadata correction, by the stack's model through the shared
llm-caller package (LLM_API_KEY, LLM_MODEL, LLM_BASE_URL).

Layered on top of the deterministic `cleaning.py`, never a replacement for it:
`clean_meta` runs first *and* is the fallback whenever the model isn't set up,
isn't answering (the mini is off or busy), errs, or returns low confidence, so
a bad model day can never leave a track worse than the deterministic result. A
rip the model couldn't be asked about is marked, and asked about again in the
background once it answers (metadata_ops.retry_missed).

What the model does:
  - Corrects title/artist (cruft removal, capitalization, Artist/Title split,
    featured-artist handling). It is told NOT to invent — clean input passes
    through unchanged.
  - Decides the album, using the playlist the track was ripped from (its title,
    owner and this track's position) as the main evidence: an artist's own
    playlist, a "Artist - Album (Full Album)" upload or a YouTube Music album
    is that album. Applied only when it lists "album" in `enriched`; it fills a
    blank album and never overwrites YouTube's own.
  - Gives the track number when the playlist is the album in order.

Two entry points share one request shape:
  correct_track(meta)     -> one call (per rip, and per retry)
  correct_tracks(items)   -> correct_track for each, stopping if the model stops answering (flask retag --llm)
and one asks about a whole album:
  album_facts(artist, album) -> its year and genre, for the library pass (metadata_ops)

Structured output is via a forced tool call, so the model must return a typed
object — no free-text parsing.
"""
import logging

import llm_caller

log = logging.getLogger("tapes.llm")

TIMEOUT = 30  # seconds for one track's answer: a short tool call, and rips wait on it

_TOOL = {
    "name": "corrected_metadata",
    "description": "Return corrected, normalized metadata for one music track.",
    "input_schema": {
        "type": "object",
        "properties": {
            "title": {
                "type": "string",
                "description": (
                    "Corrected song title: upload cruft removed, natural title case, "
                    "'(feat. X)' appended if there's a featured artist. Return unchanged "
                    "if already clean. Never invent or translate."
                ),
            },
            "artist": {
                "type": "string",
                "description": (
                    "Corrected primary artist. Strip channel suffixes (VEVO, Official, "
                    "'- Topic', Records). Never invent."
                ),
            },
            "album": {
                "type": ["string", "null"],
                "description": (
                    "The album this recording belongs to, spelled as officially released; "
                    "null if unknown or if the playlist is not an album."
                ),
            },
            "track_no": {
                "type": ["integer", "null"],
                "description": (
                    "Track number on that album; null unless you know it or the playlist is the album in order."
                ),
            },
            "year": {
                "type": ["integer", "null"],
                "description": "The album's release year; null unless the evidence or your knowledge is certain.",
            },
            "genre": {
                "type": ["string", "null"],
                "description": (
                    "The album's primary genre in one or two words ('pop', 'hip hop', 'indie rock'); "
                    "null unless certain."
                ),
            },
            "disc_no": {
                "type": ["integer", "null"],
                "description": "The disc this recording sits on for a multi-disc album; null unless certain.",
            },
            "confidence": {
                "type": "string",
                "enum": ["high", "medium", "low"],
                "description": "Your confidence in the title/artist correction.",
            },
            "enriched": {
                "type": "array",
                "items": {"type": "string", "enum": ["album", "year", "genre", "disc"]},
                "description": (
                    'Include "album" only if you are confident enough to apply it; likewise "year", '
                    '"genre" and "disc" for those fields; otherwise leave empty.'
                ),
            },
        },
        "required": ["title", "artist", "album", "track_no", "year", "genre", "disc_no", "confidence", "enriched"],
        "additionalProperties": False,
    },
}

_SYSTEM = (
    "You normalize music-track metadata from automated rips (often from YouTube).\n"
    "Correct the title and artist:\n"
    "- Strip upload cruft: (Official Video), [Lyrics], Audio, HD, 4K, Visualizer, "
    "VEVO, '- Topic', etc.\n"
    "- Fix capitalization to natural title case.\n"
    "- If the title is 'Artist - Song', split it; the artist is usually the part that "
    "names a real performer (the other part is the song).\n"
    "- Move a featured artist into the title as '(feat. Name)'.\n"
    "- Do NOT invent or translate. If the title/artist are already clean, return them "
    "unchanged.\n"
    "You may also be given the source URL, the uploader/channel (often the artist, or "
    "their VEVO/'- Topic'/label channel), yt-dlp's own parsed track/artist/album/year, "
    "and the playlist the track was downloaded from: its title, its owner, and this "
    "track's position in it. Treat these as evidence — the channel is a strong artist "
    "hint and yt-dlp's album is reliable — but never invent.\n"
    "Album: decide whether the playlist IS an album by this artist. It is when its owner "
    "is the artist (e.g. 'Sunburn' on Dominic Fike's channel), when the title names the "
    "artist and an album ('Dominic Fike - Sunburn (Full Album)', 'SZA 'SOS' Album', "
    "'Sunburn by Dominic Fike'), or when it is a YouTube Music album (id starting "
    "OLAK5uy_). It is NOT when it is a mood or mix ('chill vibes', 'Frank Ocean but "
    "slowed', '8D', 'sped up'), a channel section ('Uploads', 'Music Videos', 'Singles'), "
    "a compilation of several artists, or names a different artist. A parsed guess may be "
    "given; correct it if wrong. Give the album its official name and capitalisation "
    "('don’t forget about me, demos' → \"Don't Forget About Me, Demos\"). If the playlist "
    "is not an album, you may still give the album from your own knowledge of this exact "
    "recording, but only when certain. When the playlist is the album in order, its "
    "position is the track number. List \"album\" in `enriched` only when you are "
    "confident; prefer null over a plausible guess.\n"
    "You may also give the album's release year, its primary genre, and the disc "
    "number on a multi-disc album. List each in `enriched` only when certain; "
    "prefer null over a guess.\n"
    "Always call the corrected_metadata tool exactly once."
)


def _user_content(meta: dict) -> str:
    # Only non-empty fields are sent. Per-rip calls carry the source signals;
    # the bulk retag path has just filename + current tags.
    fields = [
        ("Filename", meta.get("filename")),
        ("Source URL", meta.get("url")),
        ("Source channel/uploader", meta.get("channel")),
        ("Source playlist", meta.get("playlist")),
        ("Playlist id", meta.get("playlist_id")),
        ("Playlist owner", meta.get("playlist_owner")),
        ("Position in playlist", meta.get("playlist_index")),
        ("Album parsed from the playlist", meta.get("playlist_album")),
        ("Current title", meta.get("title")),
        ("Current artist", meta.get("artist")),
        ("Current album", meta.get("album")),
        ("yt-dlp track", meta.get("yt_track")),
        ("yt-dlp artist", meta.get("yt_artist")),
        ("yt-dlp album", meta.get("yt_album")),
        ("yt-dlp release year", meta.get("year")),
    ]
    return "\n".join(f"{label}: {val}" for label, val in fields if val)


def _params(meta: dict) -> dict:
    return dict(
        max_tokens=512,
        temperature=0,
        system=_SYSTEM,
        tools=[_TOOL],
        tool_choice={"type": "tool", "name": "corrected_metadata"},
        messages=[{"role": "user", "content": _user_content(meta)}],
    )


def _normalize(raw: dict) -> dict:
    """Sanitize the tool output; only keep the album (and year/genre/disc) when
    the model flagged them in `enriched`."""
    enriched = set(raw.get("enriched") or [])

    def _str(key):
        v = raw.get(key)
        return v.strip() if isinstance(v, str) and v.strip() else None

    track_no = raw.get("track_no")
    album = _str("album") if "album" in enriched else None
    year = raw.get("year")
    year = year if "year" in enriched and isinstance(year, int) and 1900 < year < 2100 else None
    genre = _str("genre") if "genre" in enriched else None
    disc = raw.get("disc_no")
    disc = disc if "disc" in enriched and isinstance(disc, int) and 0 < disc < 100 else None
    return {
        "title": _str("title"),
        "artist": _str("artist"),
        "confidence": raw.get("confidence") or "low",
        "album": album,
        "track_no": track_no if album and isinstance(track_no, int) and 0 < track_no < 1000 else None,
        "year": year,
        "genre": genre,
        "disc_no": disc,
    }


def _parse(message) -> dict | None:
    raw = llm_caller.tool_input(message, "corrected_metadata")
    return _normalize(raw) if raw is not None else None


def correct_track(meta: dict) -> dict | None:
    """The model's correction, or None when it answered with nothing usable or
    refused the request (logged). Raises llm_caller.Unreachable when it gave no
    answer, so the caller can ask again later."""
    try:
        message = llm_caller.complete(**_params(meta), timeout=TIMEOUT)
    except llm_caller.Unreachable:
        raise
    except llm_caller.LLMError as e:
        log.warning("the model refused a tag correction (%s); using deterministic cleanup", e)
        return None
    return _parse(message)


def correct_tracks(items, *, on_item=None) -> dict:
    """Correct many tracks, one call at a time; stops when the model stops answering.

    items: iterable of (custom_id, meta). Returns {custom_id: corrected_dict | None}
    for the tracks it got to (each falls back on its own when its answer is None).
    on_item(n, total) is called after each track so callers can show progress.
    """
    if not llm_caller.enabled():
        return {}
    item_list = list(items)
    results: dict = {}
    for n, (cid, meta) in enumerate(item_list, 1):
        try:
            results[str(cid)] = correct_track(meta)
        except llm_caller.Unreachable as e:
            log.warning("the model stopped answering after %d of %d tracks (%s)", n - 1, len(item_list), e)
            break
        if on_item:
            on_item(n, len(item_list))
    return results


_ALBUM_TOOL = {
    "name": "album_facts",
    "description": "Return the release year and primary genre of one album.",
    "input_schema": {
        "type": "object",
        "properties": {
            "year": {
                "type": ["integer", "null"],
                "description": "The year the album was first released; null unless certain.",
            },
            "genre": {
                "type": ["string", "null"],
                "description": (
                    "Its primary genre in one or two words ('pop', 'hip hop', 'indie rock'); null unless certain."
                ),
            },
        },
        "required": ["year", "genre"],
        "additionalProperties": False,
    },
}


def album_facts(artist: str, album: str) -> dict:
    """The album's year and genre, each None unless the model is certain. Raises
    llm_caller.Unreachable when it gave no answer."""
    try:
        message = llm_caller.complete(
            max_tokens=128, temperature=0, tools=[_ALBUM_TOOL], tool_choice={"type": "tool", "name": "album_facts"},
            system="You know music releases. Give only what you are certain of; prefer null over a guess.",
            messages=[{"role": "user", "content": f"Album: {album}\nArtist: {artist}"}], timeout=TIMEOUT)
    except llm_caller.Unreachable:
        raise
    except llm_caller.LLMError as e:
        log.warning("the model refused an album question (%s)", e)
        return {"year": None, "genre": None}
    raw = llm_caller.tool_input(message, "album_facts") or {}
    year, genre = raw.get("year"), raw.get("genre")
    return {"year": year if isinstance(year, int) and 1900 < year < 2100 else None,
            "genre": (genre.strip()[:40] or None) if isinstance(genre, str) else None}

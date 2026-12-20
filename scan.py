import hashlib
import os
import pathlib
from io import BytesIO

import click

from models import Track, db

AUDIO_EXTS = {".mp3"}
COVER_NAMES = ("cover.jpg", "cover.png", "folder.jpg", "folder.png")
# Reserved subdir of MUSIC_DIR holding podcast episodes — not part of the music
# catalog (kept in sync with app.config["PODCAST_REL"]).
PODCAST_DIRNAME = "_podcasts"


def partial_hash(path: str, size: int) -> str:
    # Size + head/tail 64 KB: cheap identity that survives renames.
    h = hashlib.sha1()
    h.update(str(size).encode())
    with open(path, "rb") as f:
        h.update(f.read(65536))
        if size > 131072:
            f.seek(-65536, os.SEEK_END)
            h.update(f.read(65536))
    return h.hexdigest()


def _read_tags(path: str) -> dict:
    from mutagen import File as MutagenFile

    out = {
        "title": None, "artist": None, "album": None,
        "track_no": None, "duration_s": None, "bitrate": None, "cover": None,
    }
    try:
        audio = MutagenFile(path)
    except Exception:
        return out
    if audio is None:
        return out
    if audio.info is not None:
        out["duration_s"] = getattr(audio.info, "length", None)
        out["bitrate"] = getattr(audio.info, "bitrate", None)

    tags = audio.tags
    if not tags:
        return out

    def first(key):
        v = tags.get(key)
        if v is None:
            return None
        try:
            return str(v.text[0]) if hasattr(v, "text") else str(v[0])
        except Exception:
            return None

    out["title"] = first("TIT2")
    out["artist"] = first("TPE1")
    out["album"] = first("TALB")
    trck = first("TRCK")
    if trck:
        try:
            out["track_no"] = int(trck.split("/")[0])
        except (ValueError, IndexError):
            pass
    for key in tags.keys():
        if key.startswith("APIC"):
            try:
                out["cover"] = tags[key].data
            except Exception:
                pass
            break
    return out


def _write_cover(raw, abspath: pathlib.Path, cover_dir: pathlib.Path, fhash: str) -> bool:
    from PIL import Image

    if not raw:
        for cand in COVER_NAMES:
            p = abspath.parent / cand
            if p.exists():
                raw = p.read_bytes()
                break
    if not raw:
        return False
    try:
        img = Image.open(BytesIO(raw)).convert("RGB")
        img.thumbnail((500, 500))
        img.save(cover_dir / f"{fhash}.jpg", "JPEG", quality=85)
        return True
    except Exception:
        return False


def scan_library(music_dir, cover_dir, *, full=False, prune=False) -> dict:
    music_dir = pathlib.Path(music_dir)
    cover_dir = pathlib.Path(cover_dir)
    cover_dir.mkdir(parents=True, exist_ok=True)
    if not music_dir.is_dir():
        return {"error": f"MUSIC_DIR not found: {music_dir}"}

    existing = {t.file_path: t for t in Track.query.execution_options(include_deleted=True).all()}
    seen_rel = set()
    added = updated = skipped = pruned = 0

    for root, dirs, files in os.walk(music_dir):
        # Don't descend into the reserved podcast subdir — episodes aren't music.
        # Nor into dot-dirs such as the .trash/ of deleted songs.
        dirs[:] = [d for d in dirs if d != PODCAST_DIRNAME and not d.startswith(".")]
        for name in files:
            if pathlib.Path(name).suffix.lower() not in AUDIO_EXTS:
                continue
            abspath = pathlib.Path(root) / name
            rel = str(abspath.relative_to(music_dir))
            seen_rel.add(rel)
            st = abspath.stat()

            track = existing.get(rel)
            if track and not full and track.mtime == st.st_mtime \
                    and track.size_bytes == st.st_size:
                skipped += 1
                continue

            tags = _read_tags(str(abspath))
            fhash = partial_hash(str(abspath), st.st_size)
            has_cover = _write_cover(tags["cover"], abspath, cover_dir, fhash)

            if track is None:
                track = Track(file_path=rel)
                db.session.add(track)
                added += 1
            else:
                updated += 1

            track.file_hash = fhash
            track.title = tags["title"] or pathlib.Path(name).stem
            track.artist = tags["artist"]
            track.album = tags["album"]
            track.track_no = tags["track_no"]
            track.duration_s = tags["duration_s"]
            track.bitrate = tags["bitrate"]
            track.size_bytes = st.st_size
            track.mtime = st.st_mtime
            track.has_cover = has_cover

    if prune:
        for rel, track in existing.items():
            if rel not in seen_rel and track.deleted_at is None:   # trashed files live elsewhere
                db.session.delete(track)
                pruned += 1

    db.session.commit()
    return {"added": added, "updated": updated, "skipped": skipped, "pruned": pruned}


def register_cli(app):
    @app.cli.command("purge-trash")
    @click.option("--days", default=30, show_default=True, help="Remove songs trashed more than this many days ago.")
    def purge_trash_cmd(days):
        """Permanently remove old songs from the library trash."""
        from trash import purge_trash
        click.echo(f"Purged {purge_trash(app, days)} song(s) from the trash (and any tapes deleted as long ago).")

    @app.cli.command("scan")
    @click.option("--full", is_flag=True, help="Re-read every file, ignore the mtime cache.")
    @click.option("--prune", is_flag=True, help="Drop DB rows whose files are gone.")
    def scan(full, prune):
        """Index MUSIC_DIR into the catalog."""
        r = scan_library(app.config["MUSIC_DIR"], app.config["COVER_DIR"], full=full, prune=prune)
        if "error" in r:
            click.echo(r["error"])
            return
        click.echo(
            f"scan: +{r['added']} added, ~{r['updated']} updated, "
            f"{r['skipped']} unchanged" + (f", -{r['pruned']} pruned" if prune else "")
        )

    @app.cli.command("retag")
    @click.option("--write", is_flag=True, help="Apply changes (default: dry run / preview).")
    @click.option("--llm", is_flag=True,
                  help="Also correct + enrich tags with the LLM (LLM_MODEL), not just deterministic cleanup.")
    @click.option("--pending", is_flag=True,
                  help="Only tracks flagged needs_llm (rips whose LLM pass was missed). "
                       "The flag is cleared once the LLM call goes through.")
    def retag(write, llm, pending):
        """Clean title/artist tags in place (and, with --llm, fill a blank album), then rescan."""
        from mutagen.easyid3 import EasyID3

        from cleaning import clean_meta, reconcile_artist
        from models import distinct_artists

        music_dir = pathlib.Path(app.config["MUSIC_DIR"])
        track_by_path = {t.file_path: t for t in Track.query.all()}
        if pending:
            targets = sorted(music_dir / t.file_path
                             for t in track_by_path.values() if t.needs_llm)
            click.echo(f"{len(targets)} track(s) flagged for LLM retry")
            if not llm:
                click.echo("note: --pending without --llm only re-runs deterministic cleanup")
        else:
            targets = sorted(p for p in music_dir.rglob("*.mp3")
                             if PODCAST_DIRNAME not in p.relative_to(music_dir).parts)

        # Read tags + run the deterministic pass for every file up front.
        library_artists = distinct_artists()
        entries = []
        for p in targets:
            try:
                audio = EasyID3(str(p))
            except Exception:
                continue
            title = (audio.get("title") or [None])[0]
            artist = (audio.get("artist") or [None])[0]
            album = (audio.get("album") or [None])[0]
            dt_title, dt_artist = clean_meta(title, artist, library_artists)
            entries.append({
                "path": p, "audio": audio, "title": title, "artist": artist,
                "album": album, "dt_title": dt_title, "dt_artist": dt_artist,
                "track": track_by_path.get(str(p.relative_to(music_dir))),
            })

        # With --llm, send the (deterministically-cleaned) tags through the LLM.
        corrections = {}
        if llm:
            from llm_cleaning import correct_tracks
            items = [
                (str(i), {
                    "filename": e["path"].stem,
                    "title": e["dt_title"] or e["title"],
                    "artist": e["dt_artist"] or e["artist"],
                    "album": e["album"],
                })
                for i, e in enumerate(entries)
            ]
            click.echo(f"correcting {len(items)} track(s) with the LLM…")
            corrections = correct_tracks(
                items,
                on_item=lambda n, total: click.echo(f"\r  {n}/{total}", nl=False),
            )
            if items:
                click.echo()
            answered = sum(c is not None for c in corrections.values())
            if answered < len(items):
                click.echo(f"! the LLM answered for {answered} of {len(items)} (not set up, or it stopped "
                           "answering; see the log): the rest stay deterministic, and --pending picks them up later")

        # Snapped against the library as it stands at the start of the run, so the
        # first-seen spelling wins and casing variants across the library collapse
        # onto it — `flask retag --write` doubles as the dedup-existing cleanup.
        existing = distinct_artists()

        changed = cleared = 0
        for i, e in enumerate(entries):
            res = corrections.get(str(i))
            confident = bool(res) and res["confidence"] in ("high", "medium")
            new_title = (res["title"] if confident else None) or e["dt_title"]
            new_artist = (res["artist"] if confident else None) or e["dt_artist"]
            if new_artist:
                new_artist = reconcile_artist(new_artist, existing)

            # The LLM call went through this time → drop the retry flag.
            if write and res is not None and e["track"] is not None and e["track"].needs_llm:
                e["track"].needs_llm = False
                cleared += 1

            diffs, writes = [], []
            if new_title and new_title != e["title"]:
                diffs.append(("title", e["title"], new_title))
                writes.append(("title", new_title))
            if new_artist and new_artist != e["artist"]:
                diffs.append(("artist", e["artist"], new_artist))
                writes.append(("artist", new_artist))
            # Enrichment fills a blank album only — never overwrite an existing tag.
            if confident and res.get("album") and not (e["audio"].get("album") or [None])[0]:
                diffs.append(("album", None, res["album"]))
                writes.append(("album", res["album"]))
            if not diffs:
                continue

            changed += 1
            click.echo(e["path"].name)
            for field, old, new in diffs:
                click.echo(f"    {field}: {old!r} -> {new!r}")
            if write:
                for tag, val in writes:
                    e["audio"][tag] = val
                try:
                    e["audio"].save()
                except Exception as ex:  # noqa: BLE001
                    click.echo(f"    ! save failed: {ex}")

        if write and cleared:
            db.session.commit()
            click.echo(f"cleared needs_llm on {cleared} track(s)")
        click.echo(
            f"\n{changed} file(s) "
            + ("updated" if write else "would change — re-run with --write to apply")
        )
        if write and changed:
            r = scan_library(app.config["MUSIC_DIR"], app.config["COVER_DIR"], full=True)
            click.echo(f"rescan: +{r.get('added', 0)} added, ~{r.get('updated', 0)} updated")

    @app.cli.command("art")
    @click.option("--write", is_flag=True, help="Embed the fetched art (default: dry run / preview).")
    @click.option("--all", "do_all", is_flag=True,
                  help="Also re-fetch tracks that already have a cover (upgrade thumbnails).")
    def art(write, do_all):
        """Fetch real cover art from MusicBrainz for tracks with a known artist + album.

        Throttled to ~1 lookup/sec (MusicBrainz etiquette), so a large library
        takes roughly one second per track. Without --all, only covers tracks
        that currently have no art.
        """
        from art import embed_cover, fetch_cover

        music_dir = pathlib.Path(app.config["MUSIC_DIR"])
        tracks = Track.query.order_by(Track.artist, Track.album).all()
        found = 0
        for t in tracks:
            if not (t.artist and t.album):
                continue
            if t.has_cover and not do_all:
                continue
            img = fetch_cover(t.artist, t.album)
            click.echo(f"[{'FOUND' if img else '  -  '}] {t.artist} — {t.album} :: {t.title}")
            if not img:
                continue
            found += 1
            if write:
                try:
                    embed_cover(str(music_dir / t.file_path), img)
                except Exception as e:  # noqa: BLE001
                    click.echo(f"    ! embed failed: {e}")
        click.echo(
            f"\n{found} cover(s) "
            + ("embedded" if write else "found — re-run with --write to apply")
        )
        if write and found:
            r = scan_library(app.config["MUSIC_DIR"], app.config["COVER_DIR"], full=True)
            click.echo(f"rescan: ~{r.get('updated', 0)} updated")

    @app.cli.command("analyze")
    @click.option("--all", "do_all", is_flag=True, help="Re-measure every track, not just new ones.")
    @click.option("--no-tags", is_flag=True, help="Don't write ReplayGain tags into the files.")
    def analyze(do_all, no_tags):
        """Measure loudness (EBU R128) and gapless info for volume levelling and
        gapless playback. The server also does this in the background."""
        import audio_analysis as aa

        music_dir = app.config["MUSIC_DIR"]
        q = Track.query if do_all else Track.query.filter(Track.audio_analyzed_at.is_(None))
        tracks = q.order_by(Track.artist, Track.album, Track.track_no).all()
        albums = set()
        for t in tracks:
            ok = aa.analyze_track(t, music_dir)
            lufs = f"{t.loudness_lufs:6.1f} LUFS" if ok else "  failed  "
            gap = "gapless" if t.audio_samples else "no gapless info"
            click.echo(f"[{lufs}] {t.artist or '?'} — {t.title} ({gap})")
            albums.add(t.album)
            db.session.commit()
        for album in albums:
            if album:
                aa.refresh_album(album, music_dir, write_tags=not no_tags)
        if not no_tags:
            for t in tracks:
                if not t.album and t.loudness_lufs is not None:
                    aa.write_replaygain_tags(str(pathlib.Path(music_dir) / t.file_path),
                                             aa.Loudness(t.loudness_lufs, t.true_peak_db), None)
        db.session.commit()
        click.echo(f"\nmeasured {len(tracks)} track(s) in {len([a for a in albums if a])} album(s)")

    @app.cli.command("fingerprint")
    @click.option("--all", "do_all", is_flag=True,
                  help="Re-fingerprint every track, not just those missing one.")
    def fingerprint(do_all):
        """Backfill acoustic fingerprints so existing tracks dedupe against new rips.

        Needs the `fpcalc` binary (no API key). Stores each track's Chromaprint
        fingerprint — the same data the rip-time content dedup compares against.
        """
        import fingerprint as fpr

        music_dir = pathlib.Path(app.config["MUSIC_DIR"])
        tracks = Track.query.order_by(Track.artist, Track.title).all()
        done = 0
        for t in tracks:
            if t.fingerprint and not do_all:
                continue
            computed = fpr.compute(str(music_dir / t.file_path))
            click.echo(f"[{'fp' if computed else ' -'}] {t.artist or '?'} — {t.title}")
            if computed:
                t.fingerprint = fpr.encode(computed[1])
                done += 1
        db.session.commit()
        click.echo(f"\nfingerprinted {done} track(s)")

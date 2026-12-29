import json
import time
from datetime import timedelta

from flask import Blueprint, Response, abort, current_app, jsonify, request, stream_with_context
from flask_login import current_user, login_required

import netguard
import youtube
from downloader import enqueue, expand_playlist, pause_message
from models import DownloadJob, Playlist, db, utcnow

downloads_blueprint = Blueprint("downloads", __name__)


# Finished jobs stay in the panel this long (or until dismissed), so you can
# see what came of a rip instead of it silently vanishing.
RECENT = timedelta(minutes=30)


def _active_jobs(user_id):
    return (DownloadJob.query.filter_by(user_id=user_id)
            .filter(DownloadJob.status.in_(["queued", "running"]))
            .order_by(DownloadJob.created_at.desc()).all())


def _panel_jobs(user_id):
    """Active jobs plus recently finished, undismissed ones, newest first."""
    recent = (DownloadJob.query.filter_by(user_id=user_id)
              .filter(DownloadJob.status.in_(["done", "error"]),
                      DownloadJob.finished_at >= utcnow() - RECENT,
                      DownloadJob.dismissed.isnot(True))
              .order_by(DownloadJob.finished_at.desc()).all())
    return _active_jobs(user_id) + recent


def _panel_payload(uid):
    """The panel's jobs for the API. While the music disk is low, queued jobs
    carry the pause message, so waiting rips say why instead of sitting silent."""
    payload = [j.to_dict() for j in _panel_jobs(uid)]
    paused = pause_message(current_app)
    if paused:
        for d in payload:
            if d["status"] == "queued":
                d["message"] = paused
    return payload


@downloads_blueprint.route("/api/youtube/search")
@login_required
def youtube_search():
    """Videos on YouTube matching `q` (nothing is downloaded): links to rip,
    and the channel each came from, to follow as a show."""
    query = request.args.get("q", "").strip()
    if not query:
        abort(400, "Say what to search for.")
    limit = min(max(request.args.get("limit", 10, type=int), 1), 20)
    results = youtube.search(query, limit)
    if results is None:
        abort(502, "Couldn't search YouTube. Try again later.")
    return jsonify(results)


@downloads_blueprint.route("/api/downloads", methods=["GET"])
@login_required
def list_jobs():
    return jsonify(_panel_payload(current_user.id))


@downloads_blueprint.route("/api/downloads/<int:job_id>", methods=["DELETE"])
@login_required
def dismiss_job(job_id):
    """Hide a finished job from the panel."""
    job = DownloadJob.query.filter_by(id=job_id, user_id=current_user.id).first_or_404()
    job.dismissed = True
    db.session.commit()
    return "", 204


@downloads_blueprint.route("/api/downloads/stream")
@login_required
def stream_jobs():
    """Server-Sent Events of active jobs. Job state lives in the DB (shared
    across workers), so we poll it here and push only on change. Ends shortly
    after the queue drains; the client reopens the stream on the next submit."""
    uid = current_user.id

    @stream_with_context
    def gen():
        last = None
        idle = ticks = 0
        while True:
            jobs = _active_jobs(uid)
            payload = json.dumps(_panel_payload(uid))
            if payload != last:
                last = payload
                yield f"data: {payload}\n\n"
            elif ticks % 15 == 0:
                yield ": ping\n\n"  # keep proxies from closing an idle stream
            if jobs:
                idle = 0
            else:
                idle += 1
                if idle >= 3:
                    yield "event: done\ndata: {}\n\n"
                    break
            db.session.remove()  # fresh read next loop; don't hold a txn open
            ticks += 1
            time.sleep(1)

    return Response(gen(), mimetype="text/event-stream", headers={
        "Cache-Control": "no-cache",
        "X-Accel-Buffering": "no",  # tell nginx not to buffer the stream
    })


@downloads_blueprint.route("/api/downloads", methods=["POST"])
@login_required
def create_job():
    """Rip a link. A playlist link queues every song and collects them on a new
    tape named after it, unless `playlist_id` names one of yours to put them on."""
    body = request.json or {}
    url = (body.get("url") or "").strip()
    try:
        netguard.check(url)               # a link into the home network isn't ripped (netguard.py)
    except netguard.Refused as e:
        abort(400, str(e))
    target = None
    if body.get("playlist_id") is not None:
        target = Playlist.query.filter_by(id=body["playlist_id"], user_id=current_user.id).first()
        if target is None:
            abort(404, "That playlist isn't one of yours.")

    video_urls, playlist_title, source = expand_playlist(url)

    if target is None and playlist_title:
        target = Playlist(user_id=current_user.id, name=playlist_title)
        db.session.add(target)
        db.session.flush()
    playlist_id = target.id if target else None

    jobs = []
    for i, u in enumerate(video_urls, start=1):
        job = DownloadJob(user_id=current_user.id, url=u, status="queued", playlist_id=playlist_id)
        if source:
            job.source_playlist = json.dumps(source)
            job.playlist_index = i
        db.session.add(job)
        jobs.append(job)
    db.session.commit()
    for job in jobs:
        enqueue(job.id)

    resp = {"queued": len(jobs), "playlist": target.name if target else None,
            "playlist_id": playlist_id, "job_ids": [j.id for j in jobs]}
    paused = pause_message(current_app)
    if paused:
        resp["paused"] = paused
    return jsonify(resp), 201

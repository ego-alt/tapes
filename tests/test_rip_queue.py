"""The rip queue with more than one worker process: each job runs once, and
the queue waits while the music disk is low."""
import downloader
import netguard
import routes.downloads
from models import DownloadJob, User, db


def _job(status="queued"):
    user = User.query.first()
    job = DownloadJob(user_id=user.id, url="https://www.youtube.com/watch?v=x", status=status)
    db.session.add(job)
    db.session.commit()
    return job.id


def test_only_one_worker_claims_a_job(app, client):
    client.get("/")                      # attaches the local user
    job_id = _job()
    assert downloader._claim(job_id) is True
    assert downloader._claim(job_id) is False          # the other worker skips it
    assert db.session.get(DownloadJob, job_id).status == "running"


def test_a_claimed_job_is_not_processed_twice(app, client, monkeypatch):
    client.get("/")
    job_id = _job()
    ran = []
    monkeypatch.setattr(downloader, "_find_existing", lambda url: ran.append(url) or None)
    monkeypatch.setattr(downloader, "_rip", lambda *a: None)
    downloader._process(app, job_id)
    downloader._process(app, job_id)
    assert len(ran) == 1


def test_the_downloads_list_says_when_the_queue_is_paused(app, client, monkeypatch):
    client.get("/")
    job_id = _job()
    monkeypatch.setattr(downloader, "_free_gb", lambda music_dir: 2.0)   # below the 5 GB default
    jobs = client.get("/api/downloads").get_json()
    mine = next(j for j in jobs if j["id"] == job_id)
    assert mine["status"] == "queued"
    assert mine["message"] == "paused: the music disk has 2.0 GB free"


def test_a_rip_waits_for_room_then_carries_on(app, client, monkeypatch):
    client.get("/")
    job_id = _job()
    free = iter([2.0, 2.0, 9.0])                  # low, low, then room again
    monkeypatch.setattr(downloader, "_free_gb", lambda music_dir: next(free))
    slept = []
    monkeypatch.setattr(downloader.time, "sleep", slept.append)
    ran = []
    monkeypatch.setattr(downloader, "_find_existing", lambda url: None)
    monkeypatch.setattr(downloader, "_rip", lambda *a: ran.append(a))
    downloader._process(app, job_id)
    assert slept == [downloader.PAUSE_RETRY_S] * 2
    assert ran, "the rip went ahead once there was room"
    assert db.session.get(DownloadJob, job_id).status == "running"


def test_a_submit_says_when_the_queue_is_paused(app, client, monkeypatch):
    client.get("/")
    monkeypatch.setattr(netguard, "check", lambda url: url)
    monkeypatch.setattr(routes.downloads, "enqueue", lambda job_id: None)   # no worker picks it up here
    monkeypatch.setattr(downloader, "_free_gb", lambda music_dir: 2.0)
    r = client.post("/api/downloads", json={"url": "https://www.youtube.com/watch?v=x"})
    assert r.status_code == 201
    assert r.get_json()["paused"] == "paused: the music disk has 2.0 GB free"


def test_recovery_requeues_only_interrupted_jobs(app, client):
    client.get("/")
    running, queued, done = _job("running"), _job("queued"), _job("done")
    db.session.get(DownloadJob, running).message = "downloading"
    db.session.commit()
    assert downloader.recover_interrupted_jobs() == 1
    states = {i: db.session.get(DownloadJob, i).status for i in (running, queued, done)}
    assert states == {running: "queued", queued: "queued", done: "done"}
    assert db.session.get(DownloadJob, running).message == ""   # a stale message doesn't show while it waits

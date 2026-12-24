import multiprocessing
import os

bind = "0.0.0.0:5003"
worker_class = "gthread"
# One worker with threads: a second is ~65 MB more on a Pi with 1.8 GB for
# the whole stack, and rips run one at a time anyway.
workers = 1
threads = 8
timeout = 120
keepalive = 2
accesslog = "-"
errorlog = "-"
loglevel = "info"
proc_name = "music"


def prepare():
    from flask_migrate import upgrade

    from app import create_app
    from downloader import recover_interrupted_jobs

    app = create_app()
    with app.app_context():
        upgrade()
        recover_interrupted_jobs()


def on_starting(server):
    """Bring the database schema up to date once, before any worker starts.

    A failed migration exits here, so the container never reports healthy on a
    half-upgraded schema (the deploy script then rolls back). Jobs a restart cut
    off go back in the queue here too, once, before any worker can be running
    one. The rip worker itself isn't started by this: it starts with a worker's
    first request.

    It runs in a process of its own: loaded here, the whole app would stay in the
    master's memory for good, beside the worker's copy.
    """
    child = multiprocessing.get_context("fork").Process(target=prepare)
    child.start()
    child.join()
    if child.exitcode:
        raise SystemExit("couldn't prepare the database")
    os.environ["TAPES_JOBS_RECOVERED"] = "1"   # workers inherit it and skip their own recovery

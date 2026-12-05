"""Behind the dashboard's nginx, who you are comes in a header (proxy_auth.py)."""
from flask import g

from models import User


def test_the_user_header_needs_the_proxy_secret_when_one_is_set(app, client):
    """Another container on the network (a rip runs yt-dlp on any link) can't call the
    app as you: without nginx's secret the header is ignored."""
    app.config["AUTH_PROXY_HEADER"] = "X-Forwarded-User"
    app.config["INTERNAL_AUTH_SECRET"] = "s3cret"

    def get(**headers):
        g.pop("_login_user", None)      # the tests' one app context would keep the last request's user
        return client.get("/api/tracks?q=a", headers=headers).status_code

    for sent in ({}, {"X-Internal-Auth": "wrong"}, {"X-Internal-Auth": "s3cret-and-more"}, {"X-Internal-Auth": "ś"}):
        assert get(**{"X-Forwarded-User": "mallory", **sent}) == 401
    assert User.query.filter_by(username="mallory").count() == 0
    assert get(**{"X-Forwarded-User": "ellery", "X-Internal-Auth": "s3cret"}) == 200
    assert get(**{"X-Forwarded-User": "ellery"}) == 401


def test_without_a_secret_the_header_is_enough(app, client):
    app.config["AUTH_PROXY_HEADER"] = "X-Forwarded-User"
    assert client.get("/api/tracks?q=a").status_code == 401
    g.pop("_login_user", None)
    assert client.get("/api/tracks?q=a", headers={"X-Forwarded-User": "ellery"}).status_code == 200

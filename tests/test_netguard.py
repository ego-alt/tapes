"""Links into the home network aren't fetched (netguard.py)."""
import http.server
import socket
import threading
import urllib.error
import urllib.request

import pytest

import netguard

REAL_GETADDRINFO = socket.getaddrinfo


@pytest.fixture
def dns(monkeypatch):
    """Names resolved as the test says, everything else as usual."""
    names: dict[str, str] = {}

    def resolve(host, port, *args, **kwargs):
        if host in names:
            family = socket.AF_INET6 if ":" in names[host] else socket.AF_INET
            return [(family, socket.SOCK_STREAM, socket.IPPROTO_TCP, "", (names[host], port))]
        return REAL_GETADDRINFO(host, port, *args, **kwargs)

    monkeypatch.setattr(socket, "getaddrinfo", resolve)
    return names


@pytest.mark.parametrize("url", [
    "http://127.0.0.1/", "http://localhost:8000/", "http://10.1.2.3/feed", "http://192.168.8.194/",
    "http://172.18.0.5/", "http://169.254.169.254/latest/meta-data", "http://100.100.1.1/",   # Tailscale
    "http://[::1]/", "http://[::ffff:127.0.0.1]/", "http://[fd00::1]/", "http://0.0.0.0/",
])
def test_addresses_inside_are_refused(url):
    with pytest.raises(netguard.Refused, match="inside the home network"):
        netguard.check(url)


def test_a_name_that_resolves_inside_is_refused(dns):
    dns["dashboard"] = "172.18.0.3"                  # a container on the compose network
    with pytest.raises(netguard.Refused):
        netguard.check("http://dashboard:8000/api/users")


@pytest.mark.parametrize("url", ["file:///etc/passwd", "ftp://example.com/x", "gopher://x/", "https:///nohost"])
def test_only_http_links(url):
    with pytest.raises(netguard.Refused, match="https://"):
        netguard.check(url)


def test_a_public_host_is_fetched(dns):
    dns["feeds.example"] = "93.184.216.34"
    assert netguard.check("https://feeds.example/rss") == "https://feeds.example/rss"


def test_a_redirect_inward_is_refused(dns, monkeypatch):
    """A public link that bounces to an address inside isn't followed."""
    class Bounce(http.server.BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802
            self.send_response(302)
            self.send_header("Location", f"http://inside.example:{self.server.server_port}/secret")
            self.end_headers()

        def log_message(self, *args):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Bounce)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        dns["public.example"] = "127.0.0.1"           # this test's stand-in for a public host...
        dns["inside.example"] = "10.0.0.5"
        monkeypatch.setattr(netguard, "_public", lambda a: a == "127.0.0.1")   # ...so 127.0.0.1 counts as one
        with pytest.raises(netguard.Refused):
            netguard.urlopen(f"http://public.example:{server.server_port}/feed", timeout=5)
    finally:
        server.shutdown()


def test_a_redirect_inward_is_refused_by_the_proxy(dns, monkeypatch):
    """yt-dlp follows a redirect itself, but what it then asks the proxy for is
    checked: the proxy refuses the inside host, and says so."""
    class Bounce(http.server.BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802
            self.send_response(302)
            self.send_header("Location", f"http://inside.example:{self.server.server_port}/secret")
            self.end_headers()

        def log_message(self, *args):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Bounce)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        dns["public.example"] = "127.0.0.1"           # this test's stand-in for a public host...
        dns["inside.example"] = "10.0.0.5"
        monkeypatch.setattr(netguard, "_public", lambda a: a == "127.0.0.1")   # ...so 127.0.0.1 counts as one
        opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({"http": netguard.proxy_url()}))
        with pytest.raises(urllib.error.HTTPError) as refused:
            opener.open(f"http://public.example:{server.server_port}/feed", timeout=5)
        assert "inside the home network" in refused.value.reason.lower()
    finally:
        server.shutdown()


def test_a_rip_of_a_link_inside_is_refused(client):
    r = client.post("/api/downloads", json={"url": "http://127.0.0.1:8000/admin"})
    assert r.status_code == 400 and b"inside the home network" in r.data


def test_a_feed_inside_is_refused(client):
    r = client.post("/api/podcast/add", json={"url": "http://192.168.8.1/feed.xml"})
    assert r.status_code == 400 and b"inside the home network" in r.data

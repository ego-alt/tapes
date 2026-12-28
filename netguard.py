"""Links from outside, fetched only when they lead outside.

Tapes fetches what people and assistants give it: a podcast feed, the images and
episodes the feed names, a link to rip. Left alone, a link like http://dashboard:8000/
or http://192.168.8.1/ would have this container call the rest of the home stack or the
LAN, and an assistant can be talked into adding one by text in a feed. So a link is
fetched only when every address its host resolves to is on the public internet: not
loopback, private (the compose network, the LAN), link-local, or shared (Tailscale's
100.64/10). Redirects are checked the same way, so a public link can't bounce inward.

yt-dlp does its own fetching, so a rip's link is checked before it's queued, and
yt-dlp then runs with --proxy pointing at this process's forward proxy (proxy_url):
every host it connects to is resolved and checked here before anything is connected
to, so a link that redirects inward — or a host that answers differently between
lookups (DNS rebinding) — is refused too.
"""
import ipaddress
import select
import socket
import socketserver
import threading
import urllib.request
from urllib.parse import urlparse


class Refused(ValueError):  # noqa: N818 — read as "netguard.Refused"
    """A link Tapes won't fetch; the message is fit to show."""


def _public(address: str) -> bool:
    ip = ipaddress.ip_address(address.split("%")[0])          # an IPv6 zone id isn't part of it
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    return ip.is_global


def _addresses(host: str, port: int) -> list[str]:
    """Every address a host resolves to, if they're all on the public internet; else Refused."""
    try:
        found = socket.getaddrinfo(host, port, proto=socket.IPPROTO_TCP)
    except (OSError, UnicodeError, ValueError) as e:
        raise Refused(f"Couldn't find {host}.") from e
    addresses = [info[4][0] for info in found]
    if not addresses or not all(_public(a) for a in addresses):
        raise Refused(f"{host} is inside the home network, so Tapes won't fetch it.")
    return addresses


def check(url: str) -> str:
    """The link, if it's http(s) and its host is on the public internet; else Refused."""
    p = urlparse(url)
    if p.scheme not in ("http", "https") or not p.hostname:
        raise Refused("Paste a full link starting with https://")
    _addresses(p.hostname, p.port or (443 if p.scheme == "https" else 80))
    return url


class _CheckedRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        check(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


_opener = urllib.request.build_opener(_CheckedRedirects)


def urlopen(url: str, *, headers: dict | None = None, timeout: float):
    """urllib's urlopen, for a link that leads outside, and through redirects that do."""
    return _opener.open(urllib.request.Request(check(url), headers=headers or {}), timeout=timeout)


# The forward proxy yt-dlp is run with --proxy pointing at. It resolves each host
# itself and connects only to addresses called public, so what yt-dlp follows after
# the first link — a redirect inward, a host that rebinds — is checked too.

_CONNECT_S = 30       # one address gets this long to accept, before the next is tried
_IDLE_S = 900         # a proxied connection silent this long is dropped
_INSIDE = b"HTTP/1.1 403 Inside the home network\r\nConnection: close\r\n\r\n"
_UNREACHABLE = b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n"


class _Proxy(socketserver.BaseRequestHandler):
    """One proxied connection: CONNECT tunnels https, an absolute-form request
    carries http. Both are checked before anything is connected to."""

    def handle(self):
        self.request.settimeout(_IDLE_S)
        try:
            head = self._read_head()
            if head is None:
                return
            line, _, rest = head.partition(b"\r\n\r\n")
            parts = line.decode("latin-1").split()
            if len(parts) < 2:
                return
            method, target = parts[:2]
            if method == "CONNECT":
                host, colon, port = target.rpartition(":")
                if not colon:
                    host, port = target, "443"
                self._tunnel(host.strip("[]"), int(port), rest)
            else:
                p = urlparse(target)
                if p.scheme not in ("http", "https") or not p.hostname:
                    self.request.sendall(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")
                elif p.scheme == "https":
                    self._tunnel(p.hostname, p.port or 443, rest)
                else:
                    self._forward(method, p, head, rest)
        except (OSError, ValueError):
            pass                       # a client that went away, or a malformed request

    def _read_head(self) -> bytes | None:
        head = b""
        while b"\r\n\r\n" not in head:
            chunk = self.request.recv(4096)
            if not chunk:
                return None
            head += chunk
        return head

    def _tunnel(self, host: str, port: int, rest: bytes):
        try:
            addresses = _addresses(host, port)
        except Refused:
            self.request.sendall(_INSIDE)
            return
        upstream = self._connect(addresses, port)
        if upstream is None:
            self.request.sendall(_UNREACHABLE)
            return
        self.request.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
        if rest:
            upstream.sendall(rest)
        self._pump(upstream)

    def _forward(self, method: str, p, head: bytes, rest: bytes):
        try:
            addresses = _addresses(p.hostname, p.port or 80)
        except Refused:
            self.request.sendall(_INSIDE)
            return
        upstream = self._connect(addresses, p.port or 80)
        if upstream is None:
            self.request.sendall(_UNREACHABLE)
            return
        path = p.path or "/"
        if p.query:
            path += "?" + p.query
        _, _, headers = head.partition(b"\r\n")
        upstream.sendall(method.encode("latin-1") + b" " + path.encode("latin-1") + b" HTTP/1.1\r\n"
                         + headers + b"\r\n\r\n" + rest)
        self._pump(upstream)

    def _connect(self, addresses: list[str], port: int) -> socket.socket | None:
        for address in addresses:      # connect to the checked address itself, never re-resolve the name
            try:
                return socket.create_connection((address, port), timeout=_CONNECT_S)
            except OSError:
                continue
        return None

    def _pump(self, upstream: socket.socket):
        socks = [self.request, upstream]
        while True:
            ready, _, _ = select.select(socks, [], [], _IDLE_S)
            if not ready:
                return
            for sock in ready:
                data = sock.recv(65536)
                if not data:
                    return
                (upstream if sock is self.request else self.request).sendall(data)


_proxy_lock = threading.Lock()
_proxy_url: str | None = None


def proxy_url() -> str:
    """This process's forward proxy, started on first use; yt-dlp runs with
    --proxy pointing at it, so every address it connects to is checked here."""
    global _proxy_url
    with _proxy_lock:
        if _proxy_url is None:
            server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), _Proxy)
            server.daemon_threads = True
            threading.Thread(target=server.serve_forever, daemon=True).start()
            _proxy_url = f"http://127.0.0.1:{server.server_address[1]}"
        return _proxy_url

"""Links from outside, fetched only when they lead outside.

Tapes fetches what people and assistants give it: a podcast feed, the images and
episodes the feed names, a link to rip. Left alone, a link like http://dashboard:8000/
or http://192.168.8.1/ would have this container call the rest of the home stack or the
LAN, and an assistant can be talked into adding one by text in a feed. So a link is
fetched only when every address its host resolves to is on the public internet: not
loopback, private (the compose network, the LAN), link-local, or shared (Tailscale's
100.64/10). Redirects are checked the same way, so a public link can't bounce inward.

yt-dlp does its own fetching, so a rip's link is checked before it's queued; what
yt-dlp then follows is up to it. A host that answers differently between the check
and the fetch (DNS rebinding) isn't caught here.
"""
import ipaddress
import socket
import urllib.request
from urllib.parse import urlparse


class Refused(ValueError):  # noqa: N818 — read as "netguard.Refused"
    """A link Tapes won't fetch; the message is fit to show."""


def _public(address: str) -> bool:
    ip = ipaddress.ip_address(address.split("%")[0])          # an IPv6 zone id isn't part of it
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    return ip.is_global


def check(url: str) -> str:
    """The link, if it's http(s) and its host is on the public internet; else Refused."""
    p = urlparse(url)
    if p.scheme not in ("http", "https") or not p.hostname:
        raise Refused("Paste a full link starting with https://")
    try:
        found = socket.getaddrinfo(p.hostname, p.port or (443 if p.scheme == "https" else 80), proto=socket.IPPROTO_TCP)
    except (OSError, UnicodeError, ValueError) as e:
        raise Refused(f"Couldn't find {p.hostname}.") from e
    if not found or not all(_public(info[4][0]) for info in found):
        raise Refused(f"{p.hostname} is inside the home network, so Tapes won't fetch it.")
    return url


class _CheckedRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        check(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


_opener = urllib.request.build_opener(_CheckedRedirects)


def urlopen(url: str, *, headers: dict | None = None, timeout: float):
    """urllib's urlopen, for a link that leads outside, and through redirects that do."""
    return _opener.open(urllib.request.Request(check(url), headers=headers or {}), timeout=timeout)

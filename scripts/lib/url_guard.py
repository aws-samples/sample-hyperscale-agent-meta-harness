#!/usr/bin/env python3
"""url_guard.py: the one URL rule of the tooling's urlopen calls.

`urllib.request.urlopen` also opens file:, ftp: and data: URLs, so a tool that hands it a URL from a lock file, a link or a server's answer could
read a local file or reach a host no one meant. The tools call `open_url(url, ...)` instead: it judges the URL with `check_url` and only then calls
`urllib.request.urlopen(url, **kwargs)` (timeout, context and every other keyword passed through; looked up at call time, so a test's stand-in for
urlopen still works). `url` is a string or a `urllib.request.Request`, judged by its `full_url`.

The rule (the scheme in any letter case):
  https          a host is needed;
  http           only with loopback_http=True, and only to a literal loopback address (127.0.0.0/8, ::1): a name such as localhost or
                 127.0.0.1.example.test is refused, since a name can resolve anywhere;
  file           only with file_urls=True and only on this machine (no host, or localhost): the --allow-file-urls test mode of tools_lock.py;
  anything else  refused: ftp, data, a bare path, every custom scheme. So is a URL with a user part (user@host), a blank or a control character,
                 a port that does not parse, or a host that urllib reads differently from this check.
A refusal raises `UrlRefused`, a ValueError, before anything is opened. Its message names the scheme and the rule and never the URL, so a signed
query cannot reach a log through it. A redirect that urllib follows is not judged here.

Python 3.8+, standard library only: the links proof runs it on a Mac's own Python under `python3 -I`.
"""

from __future__ import annotations

import ipaddress
import urllib.parse
import urllib.request

LOOPBACK = "a literal loopback address (127.0.0.0/8, ::1)"


class UrlRefused(ValueError):
    """A URL that the rule does not open. The message names the scheme and the rule, never the URL."""


def rule(loopback_http: bool = False, file_urls: bool = False) -> str:
    """The rule in words, for a refusal's message."""
    text = ("only https with a host, or http to %s, is opened here" % LOOPBACK) if loopback_http else "only https with a host is opened here"
    return text + (", or a file:// URL of this machine (the file mode)" if file_urls else "")


def _is_loopback(host: str) -> bool:
    try:
        return ipaddress.ip_address(host).is_loopback  # nosemgrep: is-function-without-parentheses -- the loopback check is a property of the ipaddress objects and not a method
    except ValueError:
        return False


def check_url(url: object, *, loopback_http: bool = False, file_urls: bool = False) -> str:
    """The URL's text when the rule opens it; raises UrlRefused otherwise. Nothing is opened and no name is resolved."""
    said = rule(loopback_http, file_urls)
    if isinstance(url, urllib.request.Request):
        text = url.full_url
    elif isinstance(url, str):
        text = urllib.parse.unwrap(url)  # what urllib.request.Request does with a string
    else:
        raise UrlRefused("url_guard refused a %s, not a URL: %s" % (type(url).__name__, said))
    if any(ord(c) < 33 or ord(c) == 127 for c in text):
        raise UrlRefused("url_guard refused a URL with a blank or a control character: %s" % said)
    try:
        parts = urllib.parse.urlsplit(text)
        parts.port  # noqa: B018  (a port that does not parse raises here)
    except ValueError:
        raise UrlRefused("url_guard refused a URL that does not parse: %s" % said) from None
    scheme = parts.scheme.lower()
    what = ("a URL (scheme %s)" % scheme) if scheme else "a URL without a scheme"
    if scheme == "file":
        if file_urls and parts.netloc.lower() in ("", "localhost"):
            return text
        raise UrlRefused("url_guard refused %s: %s" % (what, said))
    if scheme not in ("http", "https"):
        raise UrlRefused("url_guard refused %s: %s" % (what, said))
    host = parts.hostname or ""
    if not host:
        raise UrlRefused("url_guard refused %s without a host: %s" % (what, said))
    if "@" in parts.netloc:
        raise UrlRefused("url_guard refused %s with a user part: %s" % (what, said))
    try:
        seen = urllib.request.Request(text).host
    except ValueError:
        seen = ""
    if seen.lower() != parts.netloc.lower():
        raise UrlRefused("url_guard refused %s whose host urllib reads differently: %s" % (what, said))
    if scheme == "http" and not (loopback_http and _is_loopback(host)):
        raise UrlRefused("url_guard refused %s: %s" % (what, said))
    return text


def open_url(url: object, *, loopback_http: bool = False, file_urls: bool = False, **kwargs: object) -> object:
    """urllib.request.urlopen(url, **kwargs) for a URL that check_url passes; raises UrlRefused, before any connection, for any other."""
    check_url(url, loopback_http=loopback_http, file_urls=file_urls)
    return urllib.request.urlopen(url, **kwargs)  # nosec B310: check_url on the line above passed the URL, https with a host, http to a literal loopback address or file:// only where the caller allows them  # nosemgrep: dynamic-urllib-use-detected -- check_url on the line above passed the URL, https with a host, http to a literal loopback address or file:// only where the caller allows them

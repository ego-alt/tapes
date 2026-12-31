"""The version of the static files, which their addresses carry (?v=)."""

import hashlib
from functools import cache
from pathlib import Path


@cache
def static_version(folder: str) -> str:
    """A short hash of every static file: it changes when any of them does."""
    digest = hashlib.sha256()
    for path in sorted(p for p in Path(folder).rglob("*") if p.is_file()):
        digest.update(path.relative_to(folder).as_posix().encode() + path.read_bytes())
    return digest.hexdigest()[:10]

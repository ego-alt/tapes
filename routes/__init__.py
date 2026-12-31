from .auth import auth_blueprint
from .downloads import downloads_blueprint
from .index import index_blueprint
from .library import library_blueprint
from .podcasts import podcasts_blueprint
from .pwa import pwa_blueprint
from .spotify import spotify_blueprint
from .stream import stream_blueprint

__all__ = [
    "auth_blueprint",
    "downloads_blueprint",
    "index_blueprint",
    "library_blueprint",
    "podcasts_blueprint",
    "pwa_blueprint",
    "spotify_blueprint",
    "stream_blueprint",
]

"""Importing a Spotify export (spotify.py) and what it brought."""
from flask import Blueprint, abort, jsonify, request
from flask_login import current_user, login_required

import spotify

spotify_blueprint = Blueprint("spotify", __name__)


@spotify_blueprint.route("/api/spotify")
@login_required
def spotify_summary():
    return jsonify(spotify.summary(current_user.id))


@spotify_blueprint.route("/api/spotify", methods=["POST"])
@login_required
def spotify_import():
    """Bring in the export: the zip Spotify sends, or one of its JSON files, as `file`."""
    upload = request.files.get("file")
    if upload is None:
        abort(400, "Choose the export to bring in.")
    try:
        spotify.import_export(current_user.id, upload.stream)
    except (ValueError, OSError) as e:
        abort(400, str(e) if isinstance(e, ValueError) else "That file couldn't be read.")
    return jsonify(spotify.summary(current_user.id))

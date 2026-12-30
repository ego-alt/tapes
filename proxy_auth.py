import hmac

from flask import current_app, request

from models import User, db


def is_proxy_mode() -> bool:
    return bool(current_app.config.get("AUTH_PROXY_HEADER"))


def _get_or_create(username: str) -> User:
    user = User.query.filter_by(username=username).first()
    if user is None:
        user = User(username=username, password_hash=None)
        db.session.add(user)
        db.session.commit()
    return user


def load_user_for_request() -> User | None:
    if is_proxy_mode():
        username = request.headers.get(current_app.config["AUTH_PROXY_HEADER"])
        if not username or not from_the_proxy():
            return None
        return _get_or_create(username)
    return _get_or_create(current_app.config.get("LOCAL_USER", "local"))


def from_the_proxy() -> bool:
    """Whether the request carries INTERNAL_AUTH_SECRET as X-Internal-Auth (never, when unset)."""
    secret = current_app.config.get("INTERNAL_AUTH_SECRET")
    return bool(secret) and hmac.compare_digest(request.headers.get("X-Internal-Auth", "").encode(), secret.encode())

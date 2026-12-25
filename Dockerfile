# syntax=docker/dockerfile:1
# ---- the libraries ----
FROM python:3.11-slim AS build
COPY --from=ghcr.io/astral-sh/uv:0.14.0 /uv /bin/
# git: uv sync needs it to fetch llm-caller from GitHub.
RUN apt-get update && apt-get install -y --no-install-recommends git && rm -rf /var/lib/apt/lists/*
WORKDIR /app
# Compiled here, so the Pi doesn't do it at every start. Unchecked hashes keep the files the
# same from one build to the next, so the Pi doesn't download them again.
ENV UV_COMPILE_BYTECODE=1 \
    PYC_INVALIDATION_MODE=UNCHECKED_HASH
COPY pyproject.toml uv.lock ./
RUN uv sync --frozen --no-dev --no-install-project

# ---- the app ----
FROM python:3.11-slim
# ffmpeg: required by yt-dlp audio extraction.
# libchromaprint-tools: provides `fpcalc` for acoustic-fingerprint dedup.
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg libchromaprint-tools \
    && rm -rf /var/lib/apt/lists/* \
    && python -m compileall -q --invalidation-mode unchecked-hash /usr/local/lib/python3.11
# Deno: yt-dlp runs YouTube's player JavaScript in it to get the audio; without
# a JS runtime YouTube answers 403 to the download. yt-dlp[default] brings the
# scripts (yt-dlp-ejs).
COPY --from=denoland/deno:bin-2.9.8 /deno /usr/local/bin/deno
# A ceiling on Deno's heap: without one, solving a YouTube challenge on the Pi
# grew until the whole machine was swapping (Nov 2026). Over it, that one rip
# fails quickly instead.
ENV DENO_V8_FLAGS=--max-old-space-size=256
WORKDIR /app
COPY --from=build /app/.venv .venv
# The code last: it's all an ordinary push changes, so it's all the Pi downloads.
COPY . .
RUN python -m compileall -q -x '\.venv' .
ENV FLASK_ENV=production \
    FLASK_APP=app:create_app

EXPOSE 5003
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --start-interval=1s CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/5003 && printf 'GET /healthz HTTP/1.0\\r\\n\\r\\n' >&3 && read -r _ code _ <&3 && [ \"$code\" = 200 ]"]

# gunicorn.conf.py runs the database migrations before starting workers.
CMD [".venv/bin/gunicorn", "app:create_app()", "-c", "gunicorn.conf.py"]

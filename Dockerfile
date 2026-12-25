# syntax=docker/dockerfile:1
FROM python:3.11-slim

WORKDIR /app

# ffmpeg: required by yt-dlp audio extraction.
# libchromaprint-tools: provides `fpcalc` for acoustic-fingerprint dedup.
# git: uv sync needs it to fetch llm-caller from GitHub.
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg libchromaprint-tools git \
    && rm -rf /var/lib/apt/lists/*

COPY --from=ghcr.io/astral-sh/uv:latest /uv /uvx /bin/

# Deno: yt-dlp runs YouTube's player JavaScript in it to get the audio; without
# a JS runtime YouTube answers 403 to the download. yt-dlp[default] brings the
# scripts (yt-dlp-ejs).
COPY --from=denoland/deno:bin-2.9.8 /deno /usr/local/bin/deno
# A ceiling on Deno's heap: without one, solving a YouTube challenge on the Pi
# grew until the whole machine was swapping (Nov 2026). Over it, that one rip
# fails quickly instead.
ENV DENO_V8_FLAGS=--max-old-space-size=256

COPY pyproject.toml uv.lock /app/
RUN uv sync --frozen --no-dev --no-install-project

COPY . /app/
RUN uv sync --frozen --no-dev

ENV FLASK_ENV=production
ENV FLASK_APP=app:create_app

EXPOSE 5003
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/5003 && printf 'GET /healthz HTTP/1.0\\r\\n\\r\\n' >&3 && read -r _ code _ <&3 && [ \"$code\" = 200 ]"]

# gunicorn.conf.py runs the database migrations before starting workers.
# Straight from the virtualenv: `uv run` would install the dev tools on every start.
CMD [".venv/bin/gunicorn", "app:create_app()", "-c", "gunicorn.conf.py"]

# syntax=docker/dockerfile:1
# Tapes (rust/, docs/architecture.md): one binary serving the pages, the streams and the rip
# queue. The Python beside it is the reference the parity harness checks against; none of
# it is in the image.

# ---------- the binary ----------
FROM rust:1.100-bookworm AS build
WORKDIR /src/rust
# The dependencies first, so a change to the code doesn't build them again.
COPY rust/Cargo.toml rust/Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release --locked && rm -rf src
COPY rust/ ./
RUN touch src/main.rs && cargo build --release --locked && strip target/release/tapes

# ---------- yt-dlp ----------
# The standalone build (it brings its YouTube scripts), pinned and checked against the
# release's hashes.
FROM debian:bookworm-slim AS ytdlp
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates && rm -rf /var/lib/apt/lists/*
ARG YTDLP_VERSION=2026.12.12
WORKDIR /dl
RUN arch="$(uname -m)"; case "$arch" in aarch64) asset=yt-dlp_linux_aarch64 ;; *) asset=yt-dlp_linux ;; esac \
    && base="https://github.com/yt-dlp/yt-dlp/releases/download/$YTDLP_VERSION" \
    && curl -fsSLO "$base/$asset" && curl -fsSL "$base/SHA2-256SUMS" | grep " $asset\$" | sha256sum -c - \
    && install -m 755 "$asset" /usr/local/bin/yt-dlp

# ---------- what runs ----------
FROM debian:bookworm-slim
# ffmpeg: yt-dlp's audio extraction and the loudness pass. libchromaprint-tools: fpcalc,
# for the fingerprint dedup. Certificates: MusicBrainz, the feeds and YouTube over TLS.
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg libchromaprint-tools ca-certificates \
    && rm -rf /var/lib/apt/lists/*
# Deno: yt-dlp runs YouTube's player JavaScript in it to get the audio; without a JS
# runtime YouTube answers 403 to the download. Its heap has a ceiling: without one, solving
# a challenge on the Pi grew until the machine was swapping (Nov 2026).
COPY --from=denoland/deno:bin-2.9.8 /deno /usr/local/bin/deno
ENV DENO_V8_FLAGS=--max-old-space-size=256
COPY --from=ytdlp /usr/local/bin/yt-dlp /usr/local/bin/yt-dlp
WORKDIR /app
COPY static /app/static
COPY templates /app/templates
COPY icon.svg /app/icon.svg
COPY --from=build /src/rust/target/release/tapes /app/tapes

# Two malloc arenas, not one per thread, so memory a thread frees can be used again.
ENV MALLOC_ARENA_MAX=2

EXPOSE 5003
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --start-interval=1s CMD ["/app/tapes", "healthcheck"]
CMD ["/app/tapes", "serve"]

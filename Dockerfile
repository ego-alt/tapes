# syntax=docker/dockerfile:1
# Tapes (rust/, README.md): one binary serving the pages, the songs and the rip
# queue, with the tools it runs (yt-dlp, ffmpeg, fpcalc, Deno).

# ---------- the binary ----------
FROM rust:1.100-bookworm AS build
WORKDIR /src/rust
# The dependencies first, so a change to the code doesn't build them again.
COPY rust/Cargo.toml rust/Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release --locked && rm -rf src
COPY rust/ ./
RUN touch src/main.rs && cargo build --release --locked && strip target/release/tapes

# ---------- yt-dlp ----------
# The unpacked build (it brings its YouTube scripts), pinned and checked against the
# release's hashes. The single-file build unpacks itself on every run: 2.5 s more a search on the Pi.
FROM debian:bookworm-slim AS ytdlp
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates unzip && rm -rf /var/lib/apt/lists/*
ARG YTDLP_VERSION=2026.12.12
WORKDIR /dl
RUN arch="$(uname -m)"; case "$arch" in aarch64) name=yt-dlp_linux_aarch64 ;; *) name=yt-dlp_linux ;; esac \
    && base="https://github.com/yt-dlp/yt-dlp/releases/download/$YTDLP_VERSION" \
    && curl -fsSLO "$base/$name.zip" && curl -fsSL "$base/SHA2-256SUMS" | grep " $name.zip\$" | sha256sum -c - \
    && unzip -q "$name.zip" -d /opt/yt-dlp && chmod 755 "/opt/yt-dlp/$name" \
    && ln -s "/opt/yt-dlp/$name" /usr/local/bin/yt-dlp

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
COPY --from=ytdlp /opt/yt-dlp /opt/yt-dlp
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

# syntax=docker/dockerfile:1

# ---- build stage: static musl binary ----
FROM rust:1.100-alpine AS build
WORKDIR /build

# libsqlite3-sys compiles bundled SQLite from C sources.
RUN apk add --no-cache musl-dev

# Dependency layer: build with a stub main so dependency artifacts are
# compiled once and reused from the BuildKit cache (registry + target are
# cache mounts, so they survive COPY invalidations and keep no bulk in
# image layers). cargo-bar.sh prints progress snapshots (cargo itself
# has no compile progress bar).
COPY Cargo.toml Cargo.lock scripts/cargo-bar.sh ./
RUN mkdir -p src && echo "fn main() {}" > src/main.rs
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target,target=/build/target \
    echo "CARGO_HOME=${CARGO_HOME:-<unset>}"; du -sh /usr/local/cargo/registry /build/target 2>/dev/null || true; \
    sh ./cargo-bar.sh cargo build --release --locked -v

# Application layer: only the bot crate itself recompiles here.
COPY src src
COPY dictionaries dictionaries
COPY migrations migrations
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target,target=/build/target \
    touch src/main.rs \
    && rm -f target/release/keyread \
    && sh ./cargo-bar.sh cargo build --release --locked -v \
    && cp target/release/keyread /usr/local/bin/keyread

# ---- runtime stage ----
FROM alpine:3.24
RUN apk add --no-cache ca-certificates \
    && addgroup -S keyread \
    && adduser -S -G keyread -h /data keyread

COPY --from=build /usr/local/bin/keyread /usr/local/bin/keyread

USER keyread
ENV DB_PATH=/data/keyread.db \
    HEALTH_PORT=8080 \
    LOG_LEVEL=info
VOLUME /data
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD if [ "${HEALTH_PORT:-8080}" = "0" ]; then exit 0; else wget -qO- http://127.0.0.1:${HEALTH_PORT:-8080}/healthz || exit 1; fi

ENTRYPOINT ["/usr/local/bin/keyread"]

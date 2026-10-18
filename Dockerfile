# syntax=docker/dockerfile:1

# ---- build -----------------------------------------------------------------
FROM rust:1.99-bookworm AS build
WORKDIR /app

# Cache the dependency graph before copying source.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && printf 'fn main() {}\n' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src

COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

# ---- runtime ---------------------------------------------------------------
FROM debian:bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl libgcc-s1 \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd -g 10001 autobees \
 && useradd -u 10001 -g autobees -m -s /usr/sbin/nologin autobees \
 && mkdir -p /data && chown -R autobees:autobees /data

WORKDIR /app
COPY --from=build /app/target/release/autobees /usr/local/bin/autobees

ENV RUST_LOG=info \
    PORT=3000 \
    AUTOBEES_DB=/data/autobees.sqlite

USER autobees
EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1

CMD ["autobees"]

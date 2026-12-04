# syntax=docker/dockerfile:1

# ---- build -----------------------------------------------------------------
FROM rust:1.99-bookworm AS build
WORKDIR /app

# This box is shared with a live engine and a test suite: keep the build to
# half the cores unless the caller says otherwise.
ARG CARGO_BUILD_JOBS=2
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}

# Cache the dependency graph before copying source.
# Create dummy targets so cargo can resolve and pre-compile dependencies.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && printf 'fn main() {}\n' > src/main.rs \
 && printf '' > src/lib.rs \
 && printf 'fn main() {}\n' > fill_shadow.rs \
 && printf 'fn main() {}\n' > debug_shadow.rs \
 && printf 'fn main() {}\n' > debug_evolve.rs \
 && printf 'fn main() {}\n' > full_evolution_loop.rs \
 && cargo build --release --locked \
 && rm -rf src fill_shadow.rs debug_shadow.rs debug_evolve.rs full_evolution_loop.rs

COPY debug_evolve.rs debug_shadow.rs fill_shadow.rs full_evolution_loop.rs ./
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

# ---- runtime -----------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl gosu libgcc-s1 \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd -g 10001 autobees \
 && useradd -u 10001 -g autobees -m -s /usr/sbin/nologin autobees \
 && mkdir -p /data \
 && chown -R autobees:autobees /data

WORKDIR /app
COPY --from=build /app/target/release/autobees /usr/local/bin/autobees
COPY deploy/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh

ENV RUST_LOG=info \
    PORT=3000 \
    AUTOBEES_DATA_DIR=/data \
    AUTOBEES_DB=/data/autobees.sqlite \
    AUTOBEES_LOG_DIR=/data/logs

EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["autobees"]
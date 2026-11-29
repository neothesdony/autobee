# syntax=docker/dockerfile:1

# ---- python base (GPU) -----------------------------------------------------
FROM pytorch/pytorch:2.5.1-cuda12.1-cudnn9-runtime AS python-base
RUN pip install -U pip && pip install 'laya[vision,audio]>=0.4.23'

# ---- build -----------------------------------------------------------------
FROM rust:1.99-bookworm AS build
WORKDIR /app

# This box is shared with a live engine and a test suite: keep the build to
# half the cores unless the caller says otherwise.
ARG CARGO_BUILD_JOBS=2
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}

# Install python3.11-dev for PyO3 linking
RUN apt-get update \
 && apt-get install -y --no-install-recommends python3.11-dev libpython3.11-dev pkg-config \
 && rm -rf /var/lib/apt/lists/*

ENV PYO3_PYTHON=/usr/bin/python3.11
ENV PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1
ENV RUSTFLAGS="-L /usr/lib/x86_64-linux-gnu -l python3.11"
ENV LIBRARY_PATH="/usr/lib/x86_64-linux-gnu:${LIBRARY_PATH}"
ENV LD_LIBRARY_PATH="/usr/lib/x86_64-linux-gnu:${LD_LIBRARY_PATH}"

# Cache the dependency graph before copying source.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && printf 'fn main() {}\n' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src

COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

# ---- runtime (GPU) ---------------------------------------------------------
FROM nvidia/cuda:13.5.0-cudnn-runtime-ubuntu22.04 AS runtime

# Copy Python installation
COPY --from=python-base /opt/conda /opt/conda

# Ensure python3.11 is on PATH
ENV PATH="/opt/conda/bin:${PATH}"

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl gosu libgcc-s1 libpython3.11 \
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
# syntax=docker/dockerfile:1.7
#
# densify in one image: the Rust server, which also serves the web app (a
# Next.js static export) from its own origin, plus ffmpeg with SVT-AV1 and
# libvmaf for video.
#
#   docker build -t densify .
#   docker run -p 8080:8080 -v densify-data:/data densify
#
# HEIC needs no libheif: densify parses the HEIF container itself and decodes
# the HEVC tiles with the same ffmpeg (see "Phone media" in the README).

ARG RUST_IMAGE=rust:1.100-slim-trixie
ARG NODE_IMAGE=node:22.24-trixie-slim
ARG RUNTIME_IMAGE=debian:trixie-slim
# Fully static ffmpeg and ffprobe, built with libsvtav1 and libvmaf (whose
# models are compiled in). Pinned by digest; see github.com/wader/static-ffmpeg.
ARG FFMPEG_IMAGE=mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138
# Must match the wasm-bindgen crate in Cargo.lock.
ARG WASM_BINDGEN_VERSION=0.2.130

FROM ${FFMPEG_IMAGE} AS ffmpeg

# Toolchain shared by the wasm and server builds.
FROM ${RUST_IMAGE} AS rust
ARG WASM_BINDGEN_VERSION
RUN apt-get update \
 && apt-get install -y --no-install-recommends pkg-config libssl-dev \
 && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install wasm-bindgen-cli --version "${WASM_BINDGEN_VERSION}" --locked
WORKDIR /src
COPY Cargo.toml Cargo.lock rustfmt.toml ./
COPY .cargo ./.cargo
COPY vendor ./vendor
COPY crates ./crates
# Downloaded into this layer, once: the wasm and server stages build at the same
# time, and two cargos unpacking into one shared cache mount trip over each other.
RUN cargo fetch --locked

# The codec the browser runs: crates/wasm, as web/scripts/build-wasm.mjs builds it.
FROM rust AS wasm
RUN --mount=type=cache,target=/src/target,id=densify-wasm-target \
    cargo build -p densify-wasm --target wasm32-unknown-unknown --release --locked \
 && wasm-bindgen --target web --out-dir /wasm --omit-default-module-path \
    target/wasm32-unknown-unknown/release/densify_wasm.wasm

FROM rust AS server
RUN --mount=type=cache,target=/src/target,id=densify-server-target \
    cargo build -p densify-server --release --locked \
 && cp target/release/densify-server /densify-server

FROM ${NODE_IMAGE} AS web
# Shown as the footer's "Source code" link. AGPL-3.0 asks a public deployment
# to offer its source, so set it to your repository when you host this.
ARG NEXT_PUBLIC_SOURCE_URL=""
ENV NEXT_PUBLIC_SOURCE_URL=${NEXT_PUBLIC_SOURCE_URL} \
    NEXT_TELEMETRY_DISABLED=1
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY web/ ./
COPY --from=wasm /wasm ./src/wasm
RUN npm run build

FROM ${RUNTIME_IMAGE}
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin densify \
 && mkdir -p /data \
 && chown densify /data
COPY --from=ffmpeg /ffmpeg /ffprobe /usr/local/bin/
COPY --from=server /densify-server /usr/local/bin/densify-server
COPY --from=web /src/web/out /srv/densify
ENV BIND=0.0.0.0:8080 \
    DATA_DIR=/data \
    STATIC_DIR=/srv/densify
USER densify
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["densify-server"]

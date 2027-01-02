FROM node:26-bookworm-slim AS ui
WORKDIR /build/frontend
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM rust:1.98.1-bookworm AS backend
WORKDIR /build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock rust-toolchain.toml build.rs ./
COPY migrations/ migrations/
COPY src/ src/
COPY frontend/src/lib/is.json frontend/src/lib/is.json
COPY frontend/src/lib/locales/ frontend/src/lib/locales/
RUN cargo build --locked --release --bin hrrdarr -j 2

FROM scratch AS bundle
COPY --from=backend /build/target/release/hrrdarr /hrrdarr
COPY --from=ui /build/frontend/dist/ /web/
COPY LICENSE /LICENSE

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates ffmpeg && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0700 -o 10001 -g 10001 /data
COPY --from=bundle / /opt/hrrdarr/
WORKDIR /data
ENV HRRDARR_DATABASE_PATH=/data/hrrdarr.db
USER 10001:10001
EXPOSE 8760
ENTRYPOINT ["/opt/hrrdarr/hrrdarr"]

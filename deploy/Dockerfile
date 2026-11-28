# syntax=docker/dockerfile:1
# EasyRemote control plane image.
#
# Multi-stage: build with the Rust toolchain, ship a slim runtime with only the
# binary plus CA roots. SQLite is embedded, so no external database is required.

FROM rust:1.95-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
# Build only the server: the workspace also contains desktop/media crates that
# need platform SDKs the image does not have.
RUN cargo build --release -p er-server --locked && strip target/release/er-server

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --create-home easyremote
COPY --from=builder /src/target/release/er-server /usr/local/bin/er-server
COPY deploy/server.example.json /etc/easyremote/server.json
RUN mkdir -p /var/lib/easyremote && chown -R easyremote:easyremote /var/lib/easyremote /etc/easyremote
USER easyremote
WORKDIR /var/lib/easyremote
EXPOSE 8787/tcp
EXPOSE 3479/udp
ENV RUST_LOG=info
HEALTHCHECK --interval=30s --timeout=3s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8787/api/v1/healthz || exit 1
ENTRYPOINT ["/usr/local/bin/er-server"]
CMD ["--config", "/etc/easyremote/server.json"]

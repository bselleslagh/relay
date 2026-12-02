# syntax=docker/dockerfile:1
# Relay Hub as a small, Python-free image. Built from the repository root (compose.yaml sets the context), so the
# workspace's Cargo.lock pins every crate. The web UI and the agent plugin are compiled into the binary.
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY server ./server
# Only the hub goes into the image: leave the desktop app out of the workspace.
RUN sed -i '/"desktop"/d' Cargo.toml
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --package relay-hub --bin relay-hub \
    && cp target/release/relay-hub /usr/local/bin/relay-hub \
    && mkdir /empty-data

# glibc and libgcc only: no shell, no package manager.
FROM gcr.io/distroless/cc-debian12
COPY --from=build /usr/local/bin/relay-hub /usr/local/bin/relay-hub
# The same user as the earlier Python image, so existing data volumes stay writable.
COPY --from=build --chown=10001:10001 /empty-data /data
ENV RELAY_HUB_HOST=0.0.0.0 \
    RELAY_HUB_DATABASE=/data/relay-hub.sqlite3
USER 10001:10001
WORKDIR /data
VOLUME /data
EXPOSE 8787
HEALTHCHECK --interval=30s --timeout=5s --retries=3 CMD ["relay-hub", "healthcheck"]
CMD ["relay-hub", "serve"]

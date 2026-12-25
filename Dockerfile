# Multi-stage minimal image for headless Twister LAN Live Server (Linux x86_64 / ARM64)
FROM rust:1-slim-bookworm AS builder

WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config ca-certificates && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

# Build only twister-server without Tauri GUI workspace member
RUN sed -i '/apps\/twister-app\/src-tauri/d' Cargo.toml \
    && cargo build --release -p twister-server

FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/twister-server /usr/local/bin/twister-server

ENV RUST_LOG=twister_core=info,twister_server=info
EXPOSE 17890/tcp
EXPOSE 17891/udp

ENTRYPOINT ["twister-server"]
CMD ["--port", "17890"]

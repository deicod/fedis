FROM rust:1.100.1-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    libcurl4-openssl-dev libssl-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY migrations/ migrations/
COPY docs/experiments/observe.sql docs/experiments/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --locked --release --bin fedis && strip target/release/fedis

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libcurl4t64 libssl3t64 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /build/target/release/fedis /usr/local/bin/fedis
USER 65532:65532
ENV FEDIS_LISTEN_ADDR=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/fedis"]
CMD ["serve"]

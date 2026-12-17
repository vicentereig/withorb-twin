FROM rust:1.95.0-slim-bookworm@sha256:d7482085ff5b415f84dba5647ae71606650bdef00db7aeb69f4b3d170c3e4082 AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs ./
RUN mkdir src && touch src/main.rs && cargo fetch --locked
COPY src/ src/
ENV CARGO_PROFILE_RELEASE_OPT_LEVEL=1
RUN --network=none cargo build --release --frozen --bin orb-twin
COPY packaging/ packaging/
RUN --network=none rustc --edition 2024 -O packaging/relay.rs -o relay

FROM build AS tests
COPY tests/ tests/
COPY fixtures/ fixtures/
COPY sources/ sources/
RUN --network=none cargo test --release --frozen --test packaging && \
    cp target/release/deps/packaging-???????????????? /build/probe

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS base
WORKDIR /app
USER 65532:65532

FROM base AS client
COPY --from=tests /build/probe /probe
ENTRYPOINT ["/probe"]

FROM base AS service
LABEL org.opencontainers.image.title="orb-twin" org.opencontainers.image.version="0.1.0"
COPY --from=build /build/target/release/orb-twin /usr/local/bin/orb-twin
COPY --from=build /build/relay /usr/local/bin/relay
COPY fixtures/ fixtures/
COPY sources/ sources/
EXPOSE 8081
ENTRYPOINT ["orb-twin"]
CMD ["--port","8080"]

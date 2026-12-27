FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static ./static
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/chifi-web /usr/local/bin/chifi-web
ENV CHIFI_MUSIC=/music \
    CHIFI_SACD=/sacd \
    CHIFI_DATA=/data \
    CHIFI_BIND=0.0.0.0:8788
EXPOSE 8788
CMD ["chifi-web"]

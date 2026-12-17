FROM rust:1.100-trixie AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY web web
RUN cargo test --release --locked && cargo build --release --locked

FROM node:24-trixie-slim
LABEL org.opencontainers.image.source="https://github.com/dream10201/sdeck" \
      org.opencontainers.image.licenses="Apache-2.0"
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates python3-venv tini tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o node -g node -m 700 /data
COPY --from=builder /build/target/release/sdeck /usr/local/bin/
COPY LICENSE NOTICE /usr/share/doc/sdeck/
ENV SDECK_DATA=/data SDECK_LISTEN=0.0.0.0:8052 TZ=Asia/Shanghai
USER node
WORKDIR /data
VOLUME /data
EXPOSE 8052
ENTRYPOINT ["/usr/bin/tini","--","/usr/local/bin/sdeck"]

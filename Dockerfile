FROM rust:1.100-trixie AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY web web
RUN cargo test --release --locked && cargo build --release --locked

FROM node:current-trixie-slim AS node
FROM python:3-slim-trixie
LABEL org.opencontainers.image.source="https://github.com/dream10201/sdeck" \
      org.opencontainers.image.licenses="Apache-2.0"
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN apt-get update && apt-get install -y --no-install-recommends \
        bash ca-certificates libatomic1 libstdc++6 tini tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && groupadd -g 1000 node && useradd -m -u 1000 -g node node \
    && install -d -o node -g node -m 700 /data
COPY --from=builder /build/target/release/sdeck /usr/local/bin/
COPY LICENSE NOTICE /usr/share/doc/sdeck/
ENV SDECK_DATA=/data SDECK_LISTEN=0.0.0.0:8052 TZ=Asia/Shanghai
USER node
WORKDIR /data
VOLUME /data
EXPOSE 8052
ENTRYPOINT ["/usr/bin/tini","--","/usr/local/bin/sdeck"]

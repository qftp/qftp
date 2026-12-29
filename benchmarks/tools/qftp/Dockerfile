FROM rust:slim-trixie AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    cmake \
    clang \
    libclang-dev \
    git \
    perl \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build

# Cache dependency compilation (quiche + BoringSSL) separately from qftp sources
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && \
    cargo build --release --locked && \
    rm -rf src target/release/qftp* target/release/deps/qftp*

COPY src ./src
RUN rm -rf target/release/.fingerprint/qftp* target/release/qftp* target/release/deps/qftp* && \
    touch src/main.rs && \
    cargo build --release --locked


FROM debian:13-slim AS server

RUN apt-get update && apt-get install -y --no-install-recommends \
    openssl \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /build/target/release/qftp /usr/local/bin/qftp

RUN mkdir -p /etc/qftp /files && \
    openssl req -x509 -nodes -days 365 -newkey rsa:2048 \
        -keyout /etc/qftp/cert.key \
        -out /etc/qftp/cert.crt \
        -subj "/CN=qftp-server" && \
    chmod 600 /etc/qftp/cert.key

WORKDIR /files

EXPOSE 8080/udp

CMD ["qftp", "server", "--bind", "0.0.0.0:8080", "--cert", "/etc/qftp/cert.crt", "--key", "/etc/qftp/cert.key", "--dir", "/files"]


FROM debian:13-slim AS client

RUN apt-get update && apt-get install -y --no-install-recommends \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    conntrack \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /build/target/release/qftp /usr/local/bin/qftp

RUN mkdir -p /files/uploads /downloads

WORKDIR /downloads

CMD ["sleep", "infinity"]

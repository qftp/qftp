# Multi-stage build of Debian 13's curl against ngtcp2 + nghttp3 + GnuTLS
# (avoids OpenSSL 3.5's client QUIC engine limitations: missing NEW_CONNECTION_ID
# frames for RFC 9000 connection migration and multi-stream flow-control freezes).
FROM debian:13-slim AS curl-builder

RUN sed -i 's/^Types: deb$/Types: deb deb-src/' /etc/apt/sources.list.d/debian.sources && \
    apt-get update && apt-get install -y --no-install-recommends \
        build-essential \
        cmake \
        ninja-build \
        pkg-config \
        dpkg-dev \
        ca-certificates \
        libgnutls28-dev \
        libnghttp2-dev \
        libnghttp3-dev \
        libngtcp2-dev \
        libngtcp2-crypto-gnutls-dev \
        zlib1g-dev

WORKDIR /build
RUN apt-get source curl && \
    cd curl-* && \
    cmake -S . -B build -GNinja \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX=/opt/curl-ngtcp2 \
        -DCURL_USE_OPENSSL=OFF \
        -DCURL_USE_GNUTLS=ON \
        -DUSE_NGHTTP2=ON \
        -DUSE_NGHTTP3=ON \
        -DUSE_NGTCP2=ON \
        -DCURL_USE_LIBPSL=OFF \
        -DCURL_DISABLE_LDAP=ON \
        -DBUILD_TESTING=OFF \
        -DBUILD_SHARED_LIBS=ON \
        -DBUILD_CURL_EXE=ON && \
    cmake --build build && \
    cmake --install build

FROM debian:13-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libgnutls30t64 \
    libnghttp2-14 \
    libnghttp3-9 \
    libngtcp2-16 \
    libngtcp2-crypto-gnutls8 \
    zlib1g \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    conntrack \
    && rm -rf /var/lib/apt/lists/*

COPY --from=curl-builder /opt/curl-ngtcp2/ /usr/local/
RUN echo "/usr/local/lib" > /etc/ld.so.conf.d/curl-ngtcp2.conf && ldconfig

RUN mkdir -p /files/uploads /downloads

WORKDIR /downloads

CMD ["sleep", "infinity"]

FROM debian:13-slim

# See https://docs.docker.com/build/building/best-practices/#apt-get
RUN apt-get update && apt-get install -y \
    curl \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    conntrack \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /files/uploads /downloads

WORKDIR /downloads

CMD ["sleep", "infinity"]

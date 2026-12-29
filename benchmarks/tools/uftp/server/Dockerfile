FROM debian:13-slim

# See https://docs.docker.com/build/building/best-practices/#apt-get
RUN apt-get update && apt-get install -y \
    uftp \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /etc/uftp /files && \
    uftp_keymgt -g rsa:2048 /etc/uftp/server.key

WORKDIR /files

CMD ["sleep", "infinity"]

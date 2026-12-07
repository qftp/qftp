FROM debian:13-slim

# See https://docs.docker.com/build/building/best-practices/#apt-get
RUN apt-get update && apt-get install -y \
    openssh-client \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    conntrack \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /root/.ssh /files/uploads /downloads && chmod 700 /root/.ssh

COPY --chmod=600 ssh_config /root/.ssh/config

WORKDIR /downloads

CMD ["sleep", "infinity"]

FROM debian:13-slim

# See https://docs.docker.com/build/building/best-practices/#apt-get
RUN apt-get update && apt-get install -y \
    openssh-server \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    && rm -rf /var/lib/apt/lists/*

RUN useradd -m -s /bin/bash benchmark && \
    echo "benchmark:benchmark" | chpasswd

RUN mkdir -p /run/sshd /etc/ssh/authorized_keys /home/benchmark/files && \
    ssh-keygen -A

COPY sshd_config /etc/ssh/sshd_config
COPY --chmod=755 entrypoint.sh /usr/local/bin/entrypoint.sh

EXPOSE 22

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]

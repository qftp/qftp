FROM debian:13-slim

# See https://docs.docker.com/build/building/best-practices/#apt-get
RUN apt-get update && apt-get install -y \
    uftp \
    iputils-ping \
    iproute2 \
    nftables \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /etc/uftp /files/uploads && \
    uftp_keymgt -g rsa:2048 /etc/uftp/client.key

WORKDIR /files

EXPOSE 1044/udp

CMD ["uftpd", "-d", "-x", "1", "-D", "/files", "-U", "0x00000001", "-k", "/etc/uftp/client.key"]

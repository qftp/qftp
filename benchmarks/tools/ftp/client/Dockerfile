FROM debian:13-slim

# See https://docs.docker.com/build/building/best-practices/#apt-get
RUN apt-get update && apt-get install -y \
    lftp \
    iputils-ping \
    iproute2 \
    netbase \
    nftables \
    ethtool \
    conntrack \
    && rm -rf /var/lib/apt/lists/*

COPY --chmod=600 .netrc /root/.netrc

RUN mkdir -p /ftp-files/uploads/ /downloads

WORKDIR /downloads

CMD ["sleep", "infinity"]

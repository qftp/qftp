FROM debian:13-slim

# See https://docs.docker.com/build/building/best-practices/#apt-get
RUN apt-get update && apt-get install -y \
    vsftpd \
    openssl \
    tini \
    iputils-ping \
    iproute2 \
    nftables \
    ethtool \
    && rm -rf /var/lib/apt/lists/*

RUN useradd -m benchmark && \
    echo "benchmark:benchmark" | chpasswd

RUN mkdir -p /etc/vsftpd/ssl /home/benchmark/files/

# Generate self-signed certificate for Explicit FTPS
RUN openssl req -x509 -nodes -days 365 -newkey rsa:2048 \
    -keyout /etc/vsftpd/ssl/server.key \
    -out /etc/vsftpd/ssl/server.crt \
    -subj "/CN=ftp-server" \
    && chmod 600 /etc/vsftpd/ssl/server.key

COPY vsftpd.conf /etc/vsftpd.conf

EXPOSE 21 21100-21500

# Run vsftpd under tini so it is not PID 1 (avoids vsftpd SIGCHLD crash when reaping orphaned SSL helper grandchildren)
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["vsftpd"]

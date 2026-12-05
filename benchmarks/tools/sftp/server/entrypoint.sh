#!/bin/sh
set -e

if [ ! -f /sftp-keys/id_ed25519 ]; then
    ssh-keygen -t ed25519 -N "" -f /sftp-keys/id_ed25519
fi

chmod 600 /sftp-keys/id_ed25519
cp /sftp-keys/id_ed25519.pub /etc/ssh/authorized_keys/benchmark
chmod 644 /etc/ssh/authorized_keys/benchmark

exec /usr/sbin/sshd -D -e

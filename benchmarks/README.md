# File transfer benchmarks

This directory contains a Docker Compose benchmark suite comparing file transfer protocols and tools across TCP, UDP, and QUIC:
`ftp`, `ftps`, `sftp`, `http2`, `https2`, `http3`, `uftp`, `uftp-enc`, and `qftp`.

Per tool family, two `debian:13-slim` containers (`*-server` and `*-client`) are defined in `tools/` with `NET_ADMIN` enabled for bidirectional `tc-netem` and `nftables` network emulation.

## Manage tool containers

Start (or rebuild) all containers:
```bash
mkdir -p download-files upload-files
docker compose up --build -d
```

Stop all containers:
```bash
docker compose down
```

## Run tests

All benchmark scripts live in `tests/` and write incremental CSV output (`tests/results1.csv` … `tests/results10.csv`) while printing live progress and the final CSV table to stdout:

```bash
# Run a full scenario
python tests/test1.py

# Run with 3 repetitions (outputs mean, stdev, and success count per tool)
python tests/test5.py --reps 3

# Filter specific tools or run a fast smoke check
python tests/test10.py --tools https2,http3 --quick
```

### Benchmark scenarios

| Script | Parameter Swept | Phenomena Evaluated |
| :--- | :--- | :--- |
| `tests/test1.py` | Single file size (`1M`–`5G`) | Bulk throughput scaling at `1gbit`, `10ms` true RTT |
| `tests/test2.py` | File count (`1`–`50` x `100M`) | Multi-file transfer scaling at `1gbit`, `20ms` true RTT |
| `tests/test3.py` | Bandwidth (`20mbit`–`1gbit`) | Rate adaptation across bottleneck capacities (`20ms` RTT) |
| `tests/test4.py` | True RTT (`1ms`–`500ms`) | Bandwidth-Delay Product (BDP) & congestion window scaling |
| `tests/test5.py` | Packet loss (`0%`–`5%` random & Gilbert-Elliott burst) | Loss recovery under independent vs. correlated burst losses |
| `tests/test6.py` | Multiplexed mixed workload under `0%`–`3%` loss | TCP Head-of-Line (HoL) blocking vs. QUIC stream independence |
| `tests/test7.py` | Ephemeral vs. persistent sessions (`5ms`–`200ms` RTT) | Handshake latency (QUIC 1-RTT vs. TCP+TLS / SSH / FTP round-trips) |
| `tests/test8.py` | RTT jitter (`0ms`–`30ms`, `25%` correlation) | Out-of-order packet delivery & spurious retransmission resilience |
| `tests/test9.py` | Mid-transfer link blackout (`0s`–`8s`) | Temporary connectivity loss recovery & RTO/PTO backoff stall |
| `tests/test10.py` | NAT port rebinding & client IP change mid-transfer | QUIC Connection ID path migration vs. TCP 4-tuple connection reset |

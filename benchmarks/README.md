# File transfer benchmarks

This directory contains a download-focused Docker Compose benchmark suite comparing file transfer protocols and tools across TCP, plain UDP, and QUIC:
`ftp`, `ftps`, `sftp`, `http2`, `https2`, `http3`, `uftp`, `uftp-enc`, and `qftp`.

Per tool family, two `debian:13-slim` containers (`*-server` and `*-client`) are defined in `tools/` with `NET_ADMIN` enabled for bidirectional `tc-netem` and `nftables` network emulation.

## Manage tool containers

Start (or rebuild) all containers:
```bash
mkdir -p download-files
docker compose up --build -d
```

Stop all containers:
```bash
docker compose down
```

## Run tests

All benchmark scripts live in `tests/` and write incremental CSV output (`tests/results1.csv` … `tests/results10.csv`) while printing live progress and the final CSV table to stdout:

```bash
# Run a single scenario
python tests/test1.py

# Run with 3 repetitions (outputs mean, stdev, and success count per tool)
python tests/test5.py --reps 3

# Run the entire suite (or a subset of tests) via the unified runner
python tests/run_all.py --reps 3
python tests/run_all.py --tests 3,6,9,10 --tools encrypted --quick

# Filter specific tools or presets (all, encrypted, quic, tcp, udp)
python tests/test10.py --tools https2,http3,qftp --quick
```

### Methodology notes

- **Single-connection multiplexing**: In persistent multi-file transfers (`test2`, `test4`, `test6`, `test7`, `test8`), `http2`, `https2`, `http3`, and `qftp` each open a single connection and multiplex concurrent streams over it (without `curl --parallel-immediate`), ensuring an apples-to-apples comparison of TCP vs. QUIC stream multiplexing and Head-of-Line (HoL) blocking.
- **Bidirectional network emulation**: Propagation delay (`rtt_ms`) and jitter (`jitter_ms`) are split symmetrically across server egress (downlink) and client egress (uplink), with TSO/GSO/GRO offloads disabled so TCP and UDP/QUIC share identical MTU-sized packet queuing.
- **Symmetric packet loss (`test5`, `test6`)**: Configured loss rates (`loss_pct` and Gilbert-Elliott `gemodel`) are applied symmetrically to both server egress (downlink) and client egress (uplink), modeling a bidirectional lossy link.
- **Test 6 HoL metrics**: `results6.csv` reports both `total` (all files finished) and `small` (all 19 small `256K` files finished, measured via inode `ctime` inside `/downloads`) as flat CSV columns per tool.

### Benchmark scenarios

| Script | Parameter Swept | Phenomena Evaluated |
| :--- | :--- | :--- |
| `tests/test1.py` | Single file size (`1M`–`1G`) | Handshake crossover vs. bulk throughput scaling at `1gbit`, `10ms` true RTT |
| `tests/test2.py` | File count (`1`–`50` × `10M`) | Multi-file stream multiplexing vs. sequential transfer overhead at `1gbit`, `20ms` RTT |
| `tests/test3.py` | Uplink bandwidth (`100mbit`–`500kbit`, `100mbit` down) | Asymmetric link ACK throttling (TCP ACKs vs. QUIC ACK framing vs. UFTP NACKs) |
| `tests/test4.py` | True RTT (`5ms`–`500ms`, `5` × `10M`) | Bandwidth-Delay Product (BDP) & congestion window scaling at `1gbit` |
| `tests/test5.py` | Symmetric loss (`0%`–`5%` random & Gilbert-Elliott burst) | Single-stream loss recovery under independent vs. correlated burst losses (`20M`, `100mbit`, `30ms` RTT) |
| `tests/test6.py` | Multiplexed mixed workload (`1×10M + 19×256K`) under `0%`–`3%` symmetric loss | TCP HoL blocking vs. QUIC stream independence (reports both `total` and `small` file completion times) |
| `tests/test7.py` | Persistent vs. ephemeral sessions (`5ms`–`200ms` RTT, `15×64K`) | Handshake latency (QUIC 1-RTT vs. TCP+TLS / SSH / FTP / UFTP round-trips) |
| `tests/test8.py` | Gaussian RTT jitter (`0ms`–`30ms`, `25%` corr, `distribution normal`) | Out-of-order delivery & spurious retransmission resilience (TCP RACK-TLP vs. QUIC vs. UFTP) |
| `tests/test9.py` | Mid-transfer link blackout (`0s`–`8s`, `20M` @ `50mbit`) | Temporary connectivity outage recovery & RTO/PTO backoff stall |
| `tests/test10.py` | NAT port rebinding & client IP change mid-transfer (`20M` @ `50mbit`) | QUIC Connection ID path migration vs. TCP 4-tuple & UDP IP-bound session failure |

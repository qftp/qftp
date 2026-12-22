import argparse
import csv
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import threading
import time
from typing import Callable, NamedTuple

benchmarks_dir = Path(__file__).resolve().parent.parent
download_dir = benchmarks_dir / "download-files"
upload_dir = benchmarks_dir / "upload-files"

tools = ["ftp", "ftps", "sftp", "http2", "https2", "http3", "uftp", "uftp-enc", "qftp"]
_tool_containers = {
    "ftp": "ftp",
    "ftps": "ftp",
    "sftp": "sftp",
    "http2": "http2",
    "https2": "http2",
    "http3": "http3",
    "uftp": "uftp",
    "uftp-enc": "uftp",
    "qftp": "qftp",
}
_containers = list(dict.fromkeys(_tool_containers.values()))


def containers_for_tools(selected_tools: list[str]) -> list[str]:
    """Return unique container prefixes needed for `selected_tools`."""
    return list(dict.fromkeys(_tool_containers.get(t, t) for t in selected_tools))

_BENCH_TIME_RE = re.compile(r"__BENCH_TIME__:([0-9.]+):([0-9.]+):(\d+)")
_PREFLIGHT_CHECKED = False


class CmdResult(NamedTuple):
    returncode: int
    stdout: str
    stderr: str
    timed_out: bool = False


def ensure_directories():
    """Ensure host bind-mount directories exist before running tests."""
    download_dir.mkdir(parents=True, exist_ok=True)
    upload_dir.mkdir(parents=True, exist_ok=True)


def check_host_udp_buffers():
    """Warn once if host kernel UDP buffer limits may cap high-BDP QUIC throughput."""
    global _PREFLIGHT_CHECKED
    if _PREFLIGHT_CHECKED:
        return
    _PREFLIGHT_CHECKED = True

    rmem_path = Path("/proc/sys/net/core/rmem_max")
    if rmem_path.exists():
        try:
            rmem_max = int(rmem_path.read_text().strip())
            if rmem_max < 8 * 1024 * 1024:
                print(
                    f"[preflight] Note: host net.core.rmem_max is {rmem_max // 1024} KiB "
                    "(< 8 MiB). For high-BDP 1 Gbit/s + high-RTT QUIC benchmarks, "
                    "increasing net.core.rmem_max / wmem_max (e.g. 16777216) avoids UDP socket drops.",
                    file=sys.stderr,
                )
        except ValueError:
            pass


def _clear_directory(dir_path: Path):
    if not dir_path.exists():
        dir_path.mkdir(parents=True, exist_ok=True)
        return

    for item in dir_path.iterdir():
        if item.is_file() or item.is_symlink():
            item.unlink()
        elif item.is_dir():
            shutil.rmtree(item)


def _parse_bytes(size_str: str) -> int:
    s = size_str.strip()
    units = {"B": 1, "K": 1024, "M": 1024**2, "G": 1024**3, "T": 1024**4}
    if s[-1].upper() in units:
        return int(float(s[:-1]) * units[s[-1].upper()])
    return int(s)


def _parse_rate_bps(rate_str: str | None) -> float:
    if not rate_str:
        return 1e9
    s = rate_str.strip().lower()
    units = {
        "gbit": 1e9,
        "mbit": 1e6,
        "kbit": 1e3,
        "bit": 1.0,
    }
    for suffix, mult in units.items():
        if s.endswith(suffix):
            return float(s[: -len(suffix)]) * mult
    return 1e9


def _write_random_file(file_path: Path, size_bytes: int):
    # 16 MiB chunks keep peak Python memory usage low even for 5 GiB files
    chunk_size = 16 * 1024 * 1024
    with open(file_path, "wb") as f:
        written = 0
        while written < size_bytes:
            n = min(chunk_size, size_bytes - written)
            f.write(os.urandom(n))
            written += n


def create_download_files(count: int, size: str) -> list[str]:
    """Create `count` files with random contents of size `size` for download tests."""
    ensure_directories()
    _clear_directory(download_dir)
    size_bytes = _parse_bytes(size)
    names = []
    for i in range(count):
        name = f"file_{i + 1}"
        _write_random_file(download_dir / name, size_bytes)
        names.append(name)
    return names


def create_mixed_download_files(specs: list[tuple[str, str]]) -> list[str]:
    """Create files with custom `(filename, size_str)` specifications."""
    ensure_directories()
    _clear_directory(download_dir)
    names = []
    for name, size in specs:
        _write_random_file(download_dir / name, _parse_bytes(size))
        names.append(name)
    return names


def _exec_container(
    tool_or_container: str,
    cmd: list[str],
    *,
    server: bool = False,
    timeout: float | None = 60.0,
) -> CmdResult:
    container = _tool_containers.get(tool_or_container, tool_or_container)
    service = container + ("-server" if server else "-client")
    full_cmd = [
        "docker",
        "compose",
        "--project-directory",
        str(benchmarks_dir),
        "exec",
        "--interactive=false",
        service,
    ] + cmd
    try:
        res = subprocess.run(
            full_cmd,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return CmdResult(
            returncode=res.returncode,
            stdout=res.stdout.strip(),
            stderr=res.stderr.strip(),
            timed_out=False,
        )
    except subprocess.TimeoutExpired as exc:
        out = (exc.stdout or "") if isinstance(exc.stdout, str) else ""
        err = (exc.stderr or "") if isinstance(exc.stderr, str) else ""
        return CmdResult(
            returncode=124,
            stdout=out.strip(),
            stderr=err.strip() or f"Host subprocess timeout after {timeout}s",
            timed_out=True,
        )


def _tool_run(tool: str, cmd: list[str], server: bool = False) -> str:
    """Backward-compatible helper returning stderr."""
    res = _exec_container(tool, cmd, server=server)
    return res.stderr


def _timed_exec_container(
    tool: str,
    cmd: list[str],
    *,
    server: bool = False,
    timeout: float = 180.0,
) -> tuple[float | None, CmdResult]:
    """Execute `cmd` inside container, measuring wall time inside the container
    (excluding `docker compose exec` CLI overhead) and terminating hung processes cleanly.
    """
    wrapper = (
        "__t0=$(date +%s.%N); "
        f"timeout -k 3s {timeout:.1f}s \"$@\"; "
        "__rc=$?; "
        "__t1=$(date +%s.%N); "
        "printf '\\n__BENCH_TIME__:%s:%s:%d\\n' \"$__t0\" \"$__t1\" \"$__rc\" >&2; "
        "exit $__rc"
    )
    res = _exec_container(
        tool,
        ["sh", "-c", wrapper, "_"] + cmd,
        server=server,
        timeout=timeout + 20.0,
    )

    elapsed: float | None = None
    cleaned_stderr_lines = []
    for line in res.stderr.splitlines():
        m = _BENCH_TIME_RE.search(line)
        if m:
            t0, t1 = float(m.group(1)), float(m.group(2))
            elapsed = max(0.0, t1 - t0)
        else:
            cleaned_stderr_lines.append(line)

    timed_out = res.timed_out or res.returncode == 124
    cleaned = CmdResult(
        returncode=res.returncode,
        stdout=res.stdout,
        stderr="\n".join(cleaned_stderr_lines).strip(),
        timed_out=timed_out,
    )
    return elapsed, cleaned


def _clean_client_downloads(tool: str):
    _exec_container(
        tool,
        ["find", "/downloads", "-mindepth", "1", "-delete"],
        server=False,
        timeout=30.0,
    )


def _verify_client_downloads(tool: str, files: list[str]) -> tuple[bool, str]:
    expected = {}
    for name in files:
        host_file = download_dir / name
        if not host_file.exists():
            return False, f"Host source file missing: {name}"
        expected[name] = host_file.stat().st_size

    paths = [f"/downloads/{name}" for name in files]
    res = _exec_container(
        tool,
        ["stat", "-c", "%n:%s"] + paths,
        server=False,
        timeout=30.0,
    )
    if res.returncode != 0:
        return False, f"Missing downloaded file(s): {res.stderr or res.stdout}"

    observed = {}
    for line in res.stdout.splitlines():
        if ":" not in line:
            continue
        p_str, sz_str = line.rsplit(":", 1)
        observed[Path(p_str).name] = int(sz_str)

    for name, exp_size in expected.items():
        got_size = observed.get(name)
        if got_size is None:
            return False, f"File {name} was not downloaded"
        if got_size != exp_size:
            return (
                False,
                f"Size mismatch for {name}: expected {exp_size} B, got {got_size} B",
            )

    return True, ""


def _build_download_command(
    tool: str,
    files: list[str],
    *,
    parallel_max: int = 10,
    ephemeral: bool = False,
) -> tuple[list[str], bool]:
    """Return `(command_argv, run_on_server)` for the requested tool."""
    if ephemeral:
        # Execute each file in a fresh client/server invocation inside one container call
        match tool:
            case "ftp":
                script = (
                    'for f in "$@"; do '
                    'lftp -c "set xfer:clobber on; set net:max-retries 1; set ftp:ssl-allow no; '
                    'open ftp-server; get files/$f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, False
            case "ftps":
                script = (
                    'for f in "$@"; do '
                    'lftp -c "set xfer:clobber on; set net:max-retries 1; set ftp:ssl-force yes; '
                    "set ftp:ssl-protect-data yes; set ftp:ssl-protect-list yes; "
                    'set ssl:verify-certificate no; open ftp-server; get files/$f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, False
            case "sftp":
                script = (
                    'for f in "$@"; do '
                    'printf "get files/%s\\n" "$f" | sftp -b - sftp-server || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, False
            case "http2":
                script = (
                    'for f in "$@"; do '
                    'curl -fsS --http2-prior-knowledge -O "http://http2-server/files/$f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, False
            case "https2":
                script = (
                    'for f in "$@"; do '
                    'curl -fsSk --http2 -O "https://http2-server/files/$f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, False
            case "http3":
                script = (
                    'for f in "$@"; do '
                    'curl -fsSk --http3-only -O "https://http3-server/files/$f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, False
            case "uftp":
                script = (
                    'for f in "$@"; do '
                    'uftp -x 0 -C tfmcc -M uftp-client -H 0x00000001 -Y none "$f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, True
            case "uftp-enc":
                script = (
                    'for f in "$@"; do '
                    "uftp -x 0 -C tfmcc -M uftp-client -H 0x00000001 -Y aes256-gcm "
                    '-h sha256 -k /etc/uftp/server.key "$f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, True
            case "qftp":
                script = (
                    'for f in "$@"; do '
                    'qftp client -c "open qftp-server; get $f" || exit $?; '
                    "done"
                )
                return ["sh", "-c", script, "_"] + files, False
            case _:
                sys.exit("tool_download: unsupported tool " + tool)

    match tool:
        case "ftp":
            remote_files = " ".join(f"files/{f}" for f in files)
            return [
                "lftp",
                "-c",
                f"set xfer:clobber on; set net:max-retries 1; set ftp:ssl-allow no; open ftp-server; mget {remote_files}",
            ], False
        case "ftps":
            remote_files = " ".join(f"files/{f}" for f in files)
            return [
                "lftp",
                "-c",
                "set xfer:clobber on; set net:max-retries 1; set ftp:ssl-force yes; "
                "set ftp:ssl-protect-data yes; set ftp:ssl-protect-list yes; "
                f"set ssl:verify-certificate no; open ftp-server; mget {remote_files}",
            ], False
        case "sftp":
            return [
                "sh",
                "-c",
                'for f in "$@"; do printf "get files/%s\\n" "$f"; done | sftp -b - sftp-server',
                "_",
            ] + files, False
        case "http2":
            return [
                "curl",
                "-fsSZ",
                "--http2-prior-knowledge",
                "--parallel-max",
                str(parallel_max),
                "--parallel-immediate",
                "--remote-name-all",
            ] + [f"http://http2-server/files/{f}" for f in files], False
        case "https2":
            return [
                "curl",
                "-fsSkZ",
                "--http2",
                "--parallel-max",
                str(parallel_max),
                "--parallel-immediate",
                "--remote-name-all",
            ] + [f"https://http2-server/files/{f}" for f in files], False
        case "http3":
            return [
                "curl",
                "-fsSkZ",
                "--http3-only",
                "--parallel-max",
                str(parallel_max),
                "--parallel-immediate",
                "--remote-name-all",
            ] + [f"https://http3-server/files/{f}" for f in files], False
        case "uftp":
            return [
                "uftp",
                "-x",
                "0",
                "-C",
                "tfmcc",
                "-M",
                "uftp-client",
                "-H",
                "0x00000001",
                "-Y",
                "none",
            ] + files, True
        case "uftp-enc":
            return [
                "uftp",
                "-x",
                "0",
                "-C",
                "tfmcc",
                "-M",
                "uftp-client",
                "-H",
                "0x00000001",
                "-Y",
                "aes256-gcm",
                "-h",
                "sha256",
                "-k",
                "/etc/uftp/server.key",
            ] + files, True
        case "qftp":
            remote_files = " ".join(files)
            return [
                "qftp",
                "client",
                "--parallel",
                str(parallel_max),
                "-c",
                f"open qftp-server; mget {remote_files}",
            ], False
        case _:
            sys.exit("tool_download: unsupported tool " + tool)


def tool_download(
    tool: str,
    files: list[str],
    *,
    timeout: float = 180.0,
    parallel_max: int = 10,
    ephemeral: bool = False,
) -> tuple[float | None, str]:
    """Download `files` using `tool`, verify integrity, and return `(seconds, error_msg)`.
    Returns `(None, error_description)` if the transfer failed, timed out, or missed data.
    """
    check_host_udp_buffers()
    _clean_client_downloads(tool)

    cmd, run_on_server = _build_download_command(
        tool,
        files,
        parallel_max=parallel_max,
        ephemeral=ephemeral,
    )

    try:
        elapsed, res = _timed_exec_container(
            tool,
            cmd,
            server=run_on_server,
            timeout=timeout,
        )

        if res.timed_out:
            return None, f"TIMEOUT ({timeout:.1f}s)"

        if res.returncode != 0:
            detail = res.stderr or res.stdout or f"exit code {res.returncode}"
            detail_one_line = " | ".join(detail.splitlines()[:3])
            return None, f"EXIT {res.returncode}: {detail_one_line}"

        ok, reason = _verify_client_downloads(tool, files)
        if not ok:
            return None, f"VERIFY_FAILED: {reason}"

        return elapsed, ""
    finally:
        _clean_client_downloads(tool)


def _format_tc_delay(ms: float) -> str:
    us = int(round(ms * 1000.0))
    if us % 1000 == 0:
        return f"{us // 1000}ms"
    return f"{us}us"


def parse_duration_ms(duration: str | float | int) -> float:
    """Parse duration strings like `'100us'`, `'10ms'`, `'0.5s'` into milliseconds."""
    if isinstance(duration, (int, float)):
        return float(duration)
    s = duration.strip().lower()
    if s.endswith("us"):
        return float(s[:-2]) / 1000.0
    if s.endswith("ms"):
        return float(s[:-2])
    if s.endswith("s"):
        return float(s[:-1]) * 1000.0
    return float(s)


def _build_netem_rule(
    *,
    bandwidth: str | None,
    delay_ms: float,
    jitter_ms: float,
    jitter_corr_pct: float,
    loss_pct: float,
    gemodel: tuple[float, ...] | None,
    reorder_pct: float,
    limit: int,
) -> list[str]:
    args = ["root", "netem", "limit", str(limit)]
    if bandwidth:
        args += ["rate", bandwidth]
    if delay_ms > 0:
        args += ["delay", _format_tc_delay(delay_ms)]
        if jitter_ms > 0:
            args.append(_format_tc_delay(jitter_ms))
            if jitter_corr_pct > 0:
                args.append(f"{jitter_corr_pct:g}%")
    if gemodel is not None:
        args += ["loss", "gemodel"] + [f"{v:g}%" for v in gemodel]
    elif loss_pct > 0:
        args += ["loss", "random", f"{loss_pct:g}%"]
    if reorder_pct > 0 and delay_ms > 0:
        args += ["reorder", f"{reorder_pct:g}%", "50%"]
    return args


def _set_offloads(container: str, server: bool, enabled: bool):
    state = "on" if enabled else "off"
    _exec_container(
        container,
        ["ethtool", "-K", "eth0", "tso", state, "gso", state, "gro", state],
        server=server,
    )


def configure_network(
    *,
    bandwidth: str | None = "1gbit",
    rtt_ms: float | str = 0.0,
    jitter_ms: float | str = 0.0,
    jitter_corr_pct: float = 25.0,
    loss_pct: float = 0.0,
    gemodel: tuple[float, ...] | None = None,
    reorder_pct: float = 0.0,
    uplink_bandwidth: str | None = None,
    uplink_loss_pct: float | None = None,
    disable_offloads: bool = True,
    containers: list[str] | None = None,
):
    """Apply bidirectional `tc-netem` network emulation across tool containers.

    - `rtt_ms` and `jitter_ms` are split symmetrically across server egress (downlink)
      and client egress (uplink) so handshakes, control commands, and ACKs experience
      true round-trip propagation delay.
    - Packet queue `limit` scales automatically with BDP (minimum 100,000 packets)
      and TSO/GSO/GRO offloads are disabled by default so TCP and UDP/QUIC share
      identical MTU-sized packet queuing and loss semantics.
    """
    target_containers = containers or _containers
    net_cleanup(containers=target_containers)

    total_rtt_ms = parse_duration_ms(rtt_ms)
    total_jitter_ms = parse_duration_ms(jitter_ms)
    half_delay = total_rtt_ms / 2.0
    half_jitter = total_jitter_ms / 2.0

    up_bw = uplink_bandwidth if uplink_bandwidth is not None else bandwidth
    up_loss = uplink_loss_pct if uplink_loss_pct is not None else loss_pct

    bdp_packets = int((_parse_rate_bps(bandwidth) * max(total_rtt_ms, 10.0) / 1000.0) / (1200 * 8))
    limit = max(100_000, bdp_packets * 4)

    down_rule = _build_netem_rule(
        bandwidth=bandwidth,
        delay_ms=half_delay,
        jitter_ms=half_jitter,
        jitter_corr_pct=jitter_corr_pct,
        loss_pct=loss_pct,
        gemodel=gemodel,
        reorder_pct=reorder_pct,
        limit=limit,
    )
    up_rule = _build_netem_rule(
        bandwidth=up_bw,
        delay_ms=half_delay,
        jitter_ms=half_jitter,
        jitter_corr_pct=jitter_corr_pct,
        loss_pct=up_loss,
        gemodel=gemodel if uplink_loss_pct is None else None,
        reorder_pct=reorder_pct,
        limit=limit,
    )

    for container in target_containers:
        if disable_offloads:
            _set_offloads(container, server=True, enabled=False)
            _set_offloads(container, server=False, enabled=False)

        res_down = _exec_container(
            container,
            ["tc", "qdisc", "add", "dev", "eth0"] + down_rule,
            server=True,
        )
        if res_down.returncode != 0:
            raise RuntimeError(
                f"Failed to configure server tc on {container}-server: {res_down.stderr}"
            )

        res_up = _exec_container(
            container,
            ["tc", "qdisc", "add", "dev", "eth0"] + up_rule,
            server=False,
        )
        if res_up.returncode != 0:
            raise RuntimeError(
                f"Failed to configure client tc on {container}-client: {res_up.stderr}"
            )


def tc_add_download(tool: str, rule: str):
    """Add raw tc rule on server egress for backward compatibility."""
    res = _exec_container(
        tool,
        ["tc", "qdisc", "add", "dev", "eth0"] + rule.split(),
        server=True,
    )
    if res.returncode != 0:
        raise RuntimeError(f"tc_add_download failed on {tool}: {res.stderr}")


def tc_add_download_all(rule: str):
    """Add raw tc rule on server egress for all tools."""
    for container in _containers:
        tc_add_download(container, rule)


def set_packet_loss_download(loss_pct: float):
    """Drop `loss_pct` percent (0..100) of server->client packets on client ingress
    (wire-level drop avoids returning local `-EPERM` to server UDP `sendmsg()`).
    """
    prob = max(0.0, min(1.0, loss_pct / 100.0))
    if prob <= 0.0:
        return
    cmd = (
        "tc qdisc replace dev eth0 handle ffff: ingress && "
        f"tc filter add dev eth0 parent ffff: protocol all u32 match u32 0 0 action drop random determ {max(1, int(round(1.0 / prob)))}"
        if prob < 1.0
        else "tc qdisc replace dev eth0 handle ffff: ingress && "
        "tc filter add dev eth0 parent ffff: protocol all u32 match u32 0 0 action drop"
    )
    for container in _containers:
        res = _exec_container(container, ["sh", "-c", cmd], server=False)
        if res.returncode != 0:
            raise RuntimeError(f"set_packet_loss_download failed on {container}: {res.stderr}")


def set_link_blackout(tool_or_container: str, active: bool):
    """Enable or disable a 100% bidirectional eth0 wire blackout via `tc ingress`.

    Dropping on peer `tc ingress` rather than local `nft hook output` avoids returning
    `-EPERM` (`Operation not permitted`) synchronously to user-space UDP `sendmsg()`.
    """
    container = _tool_containers.get(tool_or_container, tool_or_container)
    for srv in (True, False):
        if active:
            cmd = (
                "tc qdisc replace dev eth0 handle ffff: ingress && "
                "tc filter add dev eth0 parent ffff: protocol all u32 match u32 0 0 action drop"
            )
            res = _exec_container(container, ["sh", "-c", cmd], server=srv)
            if res.returncode != 0:
                raise RuntimeError(f"Failed to enable blackout on {container}: {res.stderr}")
        else:
            _exec_container(
                container,
                ["sh", "-c", "tc qdisc del dev eth0 ingress 2>/dev/null || true"],
                server=srv,
            )


def run_with_mid_transfer_blackout(
    tool: str,
    files: list[str],
    *,
    trigger_after_sec: float,
    blackout_sec: float,
    timeout: float = 120.0,
) -> tuple[float | None, str]:
    """Run `tool_download` while injecting a temporary `blackout_sec` link outage
    at `trigger_after_sec` seconds into the transfer.
    """
    cancel = threading.Event()
    inj_error: list[str] = []

    def _injector():
        if cancel.wait(trigger_after_sec):
            return
        try:
            set_link_blackout(tool, True)
            cancel.wait(blackout_sec)
        except Exception as exc:
            inj_error.append(str(exc))
        finally:
            set_link_blackout(tool, False)

    worker = threading.Thread(target=_injector, daemon=True)
    worker.start()
    try:
        elapsed, err = tool_download(tool, files, timeout=timeout)
    finally:
        cancel.set()
        worker.join(timeout=10.0)
        set_link_blackout(tool, False)

    if inj_error and not err:
        return None, f"INJECTOR_ERROR: {inj_error[0]}"
    return elapsed, err


def prepare_client_secondary_ip(tool_or_container: str, host_offset: int = 240) -> tuple[str, str]:
    """Query `<container>-client` primary IPv4 and attach an unused secondary IP
    on the same Docker bridge subnet labeled `eth0:mig` for IP-migration testing.
    Returns `(primary_ip, secondary_ip)`.
    """
    container = _tool_containers.get(tool_or_container, tool_or_container)
    idx = _containers.index(container) if container in _containers else 0
    res = _exec_container(
        container,
        ["sh", "-c", "ip -4 -o addr show dev eth0 scope global | head -n1 | awk '{print $4}'"],
        server=False,
    )
    if res.returncode != 0 or "/" not in res.stdout:
        raise RuntimeError(f"Could not determine eth0 IPv4 for {container}-client: {res}")

    ip_str, prefix = res.stdout.strip().split("/", 1)
    octets = ip_str.split(".")
    secondary_ip = f"{octets[0]}.{octets[1]}.{octets[2]}.{host_offset + idx}"

    _exec_container(
        container,
        ["ip", "addr", "flush", "dev", "eth0", "label", "eth0:mig"],
        server=False,
    )
    add_res = _exec_container(
        container,
        ["ip", "addr", "add", f"{secondary_ip}/{prefix}", "dev", "eth0", "label", "eth0:mig"],
        server=False,
    )
    if add_res.returncode != 0:
        raise RuntimeError(f"Failed to assign secondary IP {secondary_ip}: {add_res.stderr}")

    # Pre-warm Docker bridge ARP cache between server and secondary client IP
    _exec_container(
        container,
        ["ping", "-c", "1", "-W", "1", secondary_ip],
        server=True,
    )
    return ip_str, secondary_ip


def trigger_client_migration(
    tool_or_container: str,
    *,
    new_ip: str,
    new_port: int = 54321,
    ip_changed: bool = False,
):
    """Switch active client flow source `(IP, port)` via SNAT + conntrack flush.

    Uses a 500 ms `notrack` Make-Before-Break handover window in raw prerouting
    (`priority -300`) so non-probing QUIC frames (`MAX_STREAM_DATA` / `MAX_DATA`)
    trigger RFC 9000 §9.2 server path migration before the old path is dropped.
    """
    container = _tool_containers.get(tool_or_container, tool_or_container)
    if ip_changed:
        notrack_rules = f'add rule ip mig rawpre iifname "eth0" ip daddr != {new_ip} notrack; '
        drop_rules = f'add rule ip mig rawpre iifname "eth0" ip daddr != {new_ip} drop; '
    else:
        notrack_rules = (
            f'add rule ip mig rawpre iifname "eth0" tcp dport != {new_port} notrack; '
            f'add rule ip mig rawpre iifname "eth0" udp dport != {new_port} notrack; '
        )
        drop_rules = (
            f'add rule ip mig rawpre iifname "eth0" tcp dport != {new_port} drop; '
            f'add rule ip mig rawpre iifname "eth0" udp dport != {new_port} drop; '
        )

    script = (
        "nft delete table ip mig 2>/dev/null || true; "
        "nft 'add table ip mig; "
        "add chain ip mig rawpre { type filter hook prerouting priority -300; }; "
        f"{notrack_rules}"
        "add chain ip mig postrouting { type nat hook postrouting priority 100; }; "
        f'add rule ip mig postrouting oifname "eth0" meta l4proto {{ tcp, udp }} snat to {new_ip}:{new_port}\'; '
        "conntrack -F >/dev/null 2>&1 || true; "
        "sleep 0.5; "
        f"nft 'flush chain ip mig rawpre; {drop_rules}'"
    )
    res = _exec_container(container, ["sh", "-c", script], server=False)
    if res.returncode != 0:
        raise RuntimeError(f"Failed to trigger migration on {container}-client: {res.stderr}")


def cleanup_client_migration(tool_or_container: str):
    container = _tool_containers.get(tool_or_container, tool_or_container)
    script = (
        "nft delete table ip mig 2>/dev/null || true; "
        "ip addr flush dev eth0 label eth0:mig 2>/dev/null || true; "
        "conntrack -F >/dev/null 2>&1 || true"
    )
    _exec_container(container, ["sh", "-c", script], server=False)


def run_with_mid_transfer_migration(
    tool: str,
    files: list[str],
    *,
    mode: str,
    trigger_after_sec: float = 1.2,
    new_port: int = 54321,
    timeout: float = 30.0,
) -> tuple[float | None, str]:
    """Run `tool_download` and trigger either `'port_rebinding'` (new source port, same IP)
    or `'ip_migration'` (new secondary IP + new source port) at `trigger_after_sec`.
    """
    if mode not in ("port_rebinding", "ip_migration"):
        raise ValueError(f"Unsupported migration mode: {mode}")

    cleanup_client_migration(tool)
    primary_ip, secondary_ip = prepare_client_secondary_ip(tool)
    target_ip = primary_ip if mode == "port_rebinding" else secondary_ip

    cancel = threading.Event()
    mig_error: list[str] = []

    def _migrator():
        if cancel.wait(trigger_after_sec):
            return
        try:
            trigger_client_migration(
                tool,
                new_ip=target_ip,
                new_port=new_port,
                ip_changed=(mode == "ip_migration"),
            )
        except Exception as exc:
            mig_error.append(str(exc))

    worker = threading.Thread(target=_migrator, daemon=True)
    worker.start()
    try:
        elapsed, err = tool_download(tool, files, timeout=timeout)
    finally:
        cancel.set()
        worker.join(timeout=10.0)
        cleanup_client_migration(tool)

    if mig_error and not err:
        return None, f"MIGRATION_ERROR: {mig_error[0]}"
    return elapsed, err


def net_cleanup(containers: list[str] | None = None):
    """Remove all applied tc, nftables, secondary-IP, and conntrack rules across tools."""
    for container in containers or _containers:
        _exec_container(container, ["nft", "delete", "table", "inet", "loss"], server=True)
        _exec_container(container, ["nft", "delete", "table", "inet", "blackout"], server=True)
        cleanup_client_migration(container)
        _exec_container(container, ["tc", "qdisc", "del", "dev", "eth0", "ingress"], server=False)
        _exec_container(container, ["tc", "qdisc", "del", "dev", "eth0", "ingress"], server=True)
        _exec_container(container, ["tc", "qdisc", "del", "dev", "eth0", "root"], server=False)
        _exec_container(container, ["tc", "qdisc", "del", "dev", "eth0", "root"], server=True)


def parse_benchmark_args(
    description: str,
    *,
    default_output: str,
    default_reps: int = 1,
    default_timeout: float = 180.0,
    default_tools: list[str] | None = None,
) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument(
        "--tools",
        type=str,
        default=",".join(default_tools or tools),
        help="Comma-separated subset of tools to benchmark",
    )
    parser.add_argument(
        "--reps",
        type=int,
        default=default_reps,
        help="Number of repetitions per data point",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=default_timeout,
        help="Per-transfer timeout in seconds",
    )
    parser.add_argument(
        "--output",
        type=str,
        default=str(Path(__file__).resolve().parent / default_output),
        help="CSV file path for incremental result output",
    )
    parser.add_argument(
        "--quick",
        action="store_true",
        help="Run a reduced parameter grid for fast smoke verification",
    )
    args = parser.parse_args()
    selected = [t.strip() for t in args.tools.split(",") if t.strip()]
    for t in selected:
        if t not in tools:
            parser.error(f"Unknown tool '{t}'. Available: {', '.join(tools)}")
    args.selected_tools = selected
    return args


def run_benchmark_grid(
    *,
    param_name: str,
    param_values: list,
    selected_tools: list[str],
    reps: int,
    output_csv: str,
    setup_point: Callable[[object], None],
    run_single: Callable[[str, object], tuple[float | None, str]],
):
    """Execute a benchmark sweep with `reps` repetitions, incremental CSV flushing,
    progress logging, and guaranteed network cleanup on exit or Ctrl+C.
    """
    out_path = Path(output_csv)
    out_path.parent.mkdir(parents=True, exist_ok=True)

    if reps <= 1:
        header = [param_name] + [f"{t}(s)" for t in selected_tools]
    else:
        header = [param_name]
        for t in selected_tools:
            header += [f"{t}_mean(s)", f"{t}_stdev(s)", f"{t}_ok"]

    rows: list[list[str]] = []
    try:
        with open(out_path, "w", newline="") as csv_file:
            writer = csv.writer(csv_file)
            writer.writerow(header)
            csv_file.flush()

            for val in param_values:
                print(f"\n=== Testing {param_name} = {val} ===", flush=True)
                setup_point(val)

                row: list[str] = [str(val)]
                for tool in selected_tools:
                    samples: list[float] = []
                    errors: list[str] = []
                    for r in range(1, reps + 1):
                        t_sec, err = run_single(tool, val)
                        rep_tag = f" (rep {r}/{reps})" if reps > 1 else ""
                        if t_sec is not None:
                            samples.append(t_sec)
                            print(f"  {tool}{rep_tag}: {t_sec:.4f}s", flush=True)
                        else:
                            errors.append(err)
                            print(f"  {tool}{rep_tag}: FAIL ({err})", flush=True)

                    if reps <= 1:
                        row.append(f"{samples[0]:.6f}" if samples else "FAIL")
                    else:
                        if samples:
                            mean_v = statistics.mean(samples)
                            stdev_v = statistics.stdev(samples) if len(samples) > 1 else 0.0
                            row += [
                                f"{mean_v:.6f}",
                                f"{stdev_v:.6f}",
                                f"{len(samples)}/{reps}",
                            ]
                        else:
                            row += ["FAIL", "FAIL", f"0/{reps}"]

                writer.writerow(row)
                csv_file.flush()
                rows.append(row)
    finally:
        net_cleanup()

    print("\n--- CSV Results (" + str(out_path) + ") ---")
    print(",".join(header))
    for r in rows:
        print(",".join(r))

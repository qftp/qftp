import subprocess
import os
import sys
import time
from pathlib import Path
import shutil

benchmarks_dir = Path(__file__).resolve().parent.parent
tools = ["ftp", "ftps", "sftp", "http2", "https2", "http3", "uftp", "uftp-enc"]
_tool_containers = {
    "ftp": "ftp",
    "ftps": "ftp",
    "sftp": "sftp",
    "http2": "http2",
    "https2": "http2",
    "http3": "http3",
    "uftp": "uftp",
    "uftp-enc": "uftp",
}
_containers = list(dict.fromkeys(_tool_containers.values()))


def _clear_directory(dir: str):
    dir_path = Path(dir)

    for item in dir_path.iterdir():
        if item.is_file() or item.is_symlink():
            item.unlink()
        elif item.is_dir():
            shutil.rmtree(item)


def _parse_bytes(size_str):
    units = {"B": 1, "K": 1024, "M": 1024**2, "G": 1024**3, "T": 1024**4}
    number, unit = size_str[:-1], size_str[-1].upper()
    return int(number) * units.get(unit, 1)


def _create_random_files(count: int, size_bytes: int, dir: str):
    block_size_bytes = _parse_bytes("1G")

    for i in range(count):
        file_name = f"file_{i + 1}"
        file_path = os.path.join(dir, file_name)
        with open(file_path, "wb") as f:
            written = 0
            while written < size_bytes:
                size = min(block_size_bytes, size_bytes - written)
                content = os.urandom(size)
                f.write(content)
                written += size


def create_download_files(count: int, size: str):
    """Create `count` files with random contents of size `size` for download tests."""
    download_dir = benchmarks_dir / "download-files"
    _clear_directory(download_dir)
    _create_random_files(count, _parse_bytes(size), download_dir)


def _tool_run(tool: str, cmd: list[str], server=False) -> str:
    container = _tool_containers.get(tool, tool)
    result = subprocess.run(
        [
            "docker",
            "compose",
            "--project-directory",
            str(benchmarks_dir),
            "exec",
            "--interactive=false",
            container + ("-server" if server else "-client"),
        ]
        + cmd,
        capture_output=True,
        text=True,
    )
    return result.stderr.strip()


def tool_download(tool: str, files: list[str]) -> tuple[float, str]:
    """Download `files` using `tool` and return the time in seconds it took."""
    start = time.perf_counter()
    output = ""

    match tool:
        case "ftp":
            output = _tool_run(
                tool,
                [
                    "lftp",
                    "-c",
                    f'set xfer:clobber on; set ftp:ssl-allow no; open ftp-server; mget {" ".join(map(lambda f: "files/" + f, files))}',
                ],
            )
        case "ftps":
            output = _tool_run(
                tool,
                [
                    "lftp",
                    "-c",
                    f'set xfer:clobber on; set ftp:ssl-force yes; set ftp:ssl-protect-data yes; set ftp:ssl-protect-list yes; set ssl:verify-certificate no; open ftp-server; mget {" ".join(map(lambda f: "files/" + f, files))}',
                ],
            )
        case "sftp":
            output = _tool_run(
                tool,
                [
                    "sh",
                    "-c",
                    'for f in "$@"; do printf "get files/%s\\n" "$f"; done | sftp -b - sftp-server',
                    "_",
                ]
                + files,
            )
        case "http2":
            output = _tool_run(
                tool,
                [
                    "curl",
                    "-Z",
                    "--http2-prior-knowledge",
                    "--parallel-max",
                    "10",
                    "--parallel-immediate",
                    "--remote-name-all",
                ]
                + list(map(lambda f: "http://http2-server/files/" + f, files)),
            )
        case "https2":
            output = _tool_run(
                tool,
                [
                    "curl",
                    "-kZ",
                    "--http2",
                    "--parallel-max",
                    "10",
                    "--parallel-immediate",
                    "--remote-name-all",
                ]
                + list(map(lambda f: "https://http2-server/files/" + f, files)),
            )
        case "http3":
            output = _tool_run(
                tool,
                [
                    "curl",
                    "-kZ",
                    "--http3",
                    "--parallel-max",
                    "10",
                    "--parallel-immediate",
                    "--remote-name-all",
                ]
                + list(map(lambda f: "https://http3-server/files/" + f, files)),
            )
        case "uftp":
            output = _tool_run(
                tool,
                [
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
                ]
                + files,
                server=True,
            )
        case "uftp-enc":
            output = _tool_run(
                tool,
                [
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
                ]
                + files,
                server=True,
            )
        case _:
            sys.exit("tool_download: unsupported tool " + tool)

    end = time.perf_counter()
    return end - start, output


def tc_add_download(tool: str, rule: str):
    """Add tc rule that affects downloads with the given tool."""
    # tc applies to egress (outgoing traffic)
    _tool_run(
        tool,
        [
            "tc",
            "qdisc",
            "add",
            "dev",
            "eth0",
        ]
        + rule.split(" "),
        server=True,
    )


def tc_add_download_all(rule: str):
    """Add tc rule that affects downloads with all tools."""
    for container in _containers:
        tc_add_download(container, rule)


def set_packet_loss_download(loss: float):
    for container in _containers:
        _tool_run(container, "nft add table inet loss".split(" "), server=True)
        _tool_run(
            container,
            "nft add chain inet loss postrouting { type filter hook output priority 0 \\; }".split(
                " "
            ),
            server=True,
        )
        _tool_run(
            container,
            f"nft add rule inet loss output random < 1.0 drop".split(" "),
            server=True,
        )


def net_cleanup():
    """Cleanup applied tc rules for all tools."""
    for container in _containers:
        _tool_run(container, "nft delete table inet loss".split(" "), server=True)

        _tool_run(container, ["tc", "qdisc", "del", "dev", "eth0", "root"])

        _tool_run(container, ["tc", "qdisc", "del", "dev", "eth0", "root"], server=True)

"""Test 3: Asymmetric link download time under constrained uplink (100 Mbit/s down, 20 ms RTT).

Sweeps client uplink bandwidth from symmetric (100 Mbit/s) down to heavily constrained
(500 kbit/s) to evaluate TCP ACK congestion/throttling (~2.2 Mbit/s ACK traffic at 100 Mbit/s)
against QUIC compact ACK ranges and UFTP NACK-only feedback.
"""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 3: Single-file download time under asymmetric / constrained uplink bandwidth",
        default_output="results3.csv",
        default_timeout=180.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    utils.create_download_files(1, "5M" if args.quick else "25M")
    uplink_rates = (
        ["100mbit", "2mbit", "500kbit"]
        if args.quick
        else ["100mbit", "10mbit", "2mbit", "1mbit", "500kbit"]
    )

    utils.run_benchmark_grid(
        param_name="uplink_bandwidth",
        param_values=uplink_rates,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda up_bw: utils.configure_network(
            bandwidth="100mbit",
            uplink_bandwidth=up_bw,
            rtt_ms=20.0,
            containers=containers,
        ),
        run_single=lambda tool, _up_bw: utils.tool_download(
            tool, ["file_1"], timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

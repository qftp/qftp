"""Test 3: Download time vs. link bandwidth (10 x 10M files, 20 ms true RTT)."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 3: Multi-file download time vs. link bandwidth",
        default_output="results3.csv",
        default_timeout=240.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    names = (
        utils.create_download_files(5, "2M")
        if args.quick
        else utils.create_download_files(10, "10M")
    )
    bandwidths = (
        ["20mbit", "100mbit", "1gbit"]
        if args.quick
        else ["20mbit", "50mbit", "100mbit", "250mbit", "500mbit", "750mbit", "1gbit"]
    )

    utils.run_benchmark_grid(
        param_name="bandwidth",
        param_values=bandwidths,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda bw: utils.configure_network(
            bandwidth=bw, rtt_ms=20.0, containers=containers
        ),
        run_single=lambda tool, _bw: utils.tool_download(
            tool, names, timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

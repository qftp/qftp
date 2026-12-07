"""Test 1: Download time vs. single file size (1 Gbit/s, 10 ms true RTT)."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 1: Single-file download time vs. file size",
        default_output="results1.csv",
        default_timeout=300.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    file_sizes = (
        ["1M", "10M", "50M"]
        if args.quick
        else ["1M", "10M", "50M", "100M", "250M", "500M", "1G", "2G", "5G"]
    )

    utils.configure_network(bandwidth="1gbit", rtt_ms=10.0, containers=containers)

    utils.run_benchmark_grid(
        param_name="file_size",
        param_values=file_sizes,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda size: utils.create_download_files(1, size),
        run_single=lambda tool, _size: utils.tool_download(
            tool, ["file_1"], timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

"""Test 2: Multi-file download scaling vs. file count (1 Gbit/s, 20 ms true RTT)."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 2: Multi-file download time vs. file count",
        default_output="results2.csv",
        default_timeout=240.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    file_size = "2M" if args.quick else "10M"
    file_counts = [1, 5, 10] if args.quick else [1, 5, 10, 25, 50]

    # Generate the maximum file set once and slice per point to avoid redundant disk I/O
    all_files = utils.create_download_files(max(file_counts), file_size)
    utils.configure_network(bandwidth="1gbit", rtt_ms=20.0, containers=containers)

    utils.run_benchmark_grid(
        param_name="file_count",
        param_values=file_counts,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda _count: None,
        run_single=lambda tool, count: utils.tool_download(
            tool, all_files[:count], timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

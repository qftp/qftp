"""Test 2: Download time vs. number of files (1 Gbit/s, 20 ms true RTT)."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 2: Multi-file download time vs. file count",
        default_output="results2.csv",
        default_timeout=300.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    file_size = "2M" if args.quick else "100M"
    file_counts = [1, 5, 10] if args.quick else [1, 2, 5, 8, 10, 15, 25, 50]

    utils.configure_network(bandwidth="1gbit", rtt_ms=20.0, containers=containers)
    current_files: list[str] = []

    def _setup(count: int):
        nonlocal current_files
        current_files = utils.create_download_files(count, file_size)

    utils.run_benchmark_grid(
        param_name="file_count",
        param_values=file_counts,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=_setup,
        run_single=lambda tool, _count: utils.tool_download(
            tool, current_files, timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

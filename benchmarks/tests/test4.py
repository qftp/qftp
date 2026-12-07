"""Test 4: Download time vs. true round-trip propagation delay (1 Gbit/s)."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 4: Multi-file download time vs. true propagation RTT",
        default_output="results4.csv",
        default_timeout=240.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    names = (
        utils.create_download_files(5, "2M")
        if args.quick
        else utils.create_download_files(10, "10M")
    )
    rtts = (
        ["1ms", "20ms", "100ms"]
        if args.quick
        else ["1ms", "5ms", "10ms", "30ms", "50ms", "100ms", "200ms", "500ms"]
    )

    utils.run_benchmark_grid(
        param_name="rtt",
        param_values=rtts,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda rtt: utils.configure_network(
            bandwidth="1gbit", rtt_ms=rtt, containers=containers
        ),
        run_single=lambda tool, _rtt: utils.tool_download(
            tool, names, timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

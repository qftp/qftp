"""Test 9: Transient connectivity outage / link blackout recovery mid-transfer."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 9: Download completion time under temporary mid-transfer link blackout",
        default_output="results9.csv",
        default_timeout=45.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)

    if args.quick:
        utils.create_download_files(1, "12M")
        bandwidth = "30mbit"  # ~3.2s uninterrupted transfer
        blackout_durations = [0.0, 0.5, 2.0]
    else:
        utils.create_download_files(1, "20M")
        bandwidth = "50mbit"  # ~3.2s uninterrupted transfer (aligned with Test 10)
        blackout_durations = [0.0, 0.5, 1.0, 2.0, 4.0, 8.0]

    utils.configure_network(bandwidth=bandwidth, rtt_ms=20.0, containers=containers)

    def _run(tool: str, blackout_sec: float):
        if blackout_sec <= 0.0:
            return utils.tool_download(tool, ["file_1"], timeout=args.timeout)
        return utils.run_with_mid_transfer_blackout(
            tool,
            ["file_1"],
            trigger_after_sec=1.0,
            blackout_sec=blackout_sec,
            timeout=args.timeout,
        )

    utils.run_benchmark_grid(
        param_name="blackout_sec",
        param_values=blackout_durations,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda _d: None,
        run_single=_run,
    )


if __name__ == "__main__":
    main()

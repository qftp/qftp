"""Test 10: Client mobility — NAT source-port rebinding & IP migration mid-transfer."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 10: Active transfer survival under NAT port rebinding and client IP migration",
        default_output="results10.csv",
        default_timeout=15.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)

    if args.quick:
        utils.create_download_files(1, "12M")
        bandwidth = "30mbit"  # ~3.2s baseline so t=1.0s hits mid-flight
    else:
        utils.create_download_files(1, "20M")
        bandwidth = "50mbit"  # ~3.2s baseline so t=1.0s hits mid-flight

    modes = ["no_migration", "port_rebinding", "ip_migration"]

    utils.configure_network(bandwidth=bandwidth, rtt_ms=20.0, containers=containers)

    def _run(tool: str, mode: str):
        if mode == "no_migration":
            return utils.tool_download(tool, ["file_1"], timeout=args.timeout)
        return utils.run_with_mid_transfer_migration(
            tool,
            ["file_1"],
            mode=mode,
            trigger_after_sec=1.0,
            timeout=args.timeout,
        )

    utils.run_benchmark_grid(
        param_name="migration_mode",
        param_values=modes,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda _m: None,
        run_single=_run,
    )


if __name__ == "__main__":
    main()

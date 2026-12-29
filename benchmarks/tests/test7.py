"""Test 7: Connection setup & handshake RTT overhead (persistent vs. ephemeral sessions)."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 7: Short-file transfers in persistent vs. ephemeral sessions across RTTs",
        default_output="results7.csv",
        default_timeout=180.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)

    names = (
        utils.create_download_files(6, "32K")
        if args.quick
        else utils.create_download_files(15, "64K")
    )
    rtts = ["5ms", "50ms"] if args.quick else ["5ms", "50ms", "100ms", "200ms"]
    cases = [f"{mode}_{rtt}" for rtt in rtts for mode in ("persistent", "ephemeral")]

    def _setup(case: str):
        _mode, rtt = case.split("_", 1)
        utils.configure_network(bandwidth="100mbit", rtt_ms=rtt, containers=containers)

    def _run(tool: str, case: str):
        mode, _rtt = case.split("_", 1)
        return utils.tool_download(
            tool,
            names,
            parallel_max=len(names),
            ephemeral=(mode == "ephemeral"),
            timeout=args.timeout,
        )

    utils.run_benchmark_grid(
        param_name="session_rtt",
        param_values=cases,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=_setup,
        run_single=_run,
    )


if __name__ == "__main__":
    main()

"""Test 8: Gaussian delay variation (jitter) & packet reordering (100 Mbit/s, 40 ms base RTT)."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 8: Multi-file download time vs. Gaussian RTT jitter / packet reordering",
        default_output="results8.csv",
        default_timeout=180.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    names = (
        utils.create_download_files(4, "1M")
        if args.quick
        else utils.create_download_files(5, "5M")
    )
    jitters = (
        ["0ms", "10ms", "25ms"]
        if args.quick
        else ["0ms", "5ms", "15ms", "30ms"]
    )

    utils.run_benchmark_grid(
        param_name="jitter",
        param_values=jitters,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda jit: utils.configure_network(
            bandwidth="100mbit",
            rtt_ms=40.0,
            jitter_ms=jit,
            jitter_corr_pct=25.0,
            jitter_dist="normal",
            containers=containers,
        ),
        run_single=lambda tool, _jit: utils.tool_download(
            tool, names, timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

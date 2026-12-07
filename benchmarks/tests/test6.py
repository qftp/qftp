"""Test 6: Head-of-Line (HoL) blocking on multiplexed mixed-size files under packet loss."""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 6: Mixed multi-file multiplexed transfer under packet loss (HoL blocking)",
        default_output="results6.csv",
        default_timeout=180.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)

    if args.quick:
        specs = [("file_large", "4M")] + [(f"file_small_{i}", "256K") for i in range(1, 10)]
        loss_rates = [0.0, 1.0, 2.0]
    else:
        specs = [("file_large", "20M")] + [(f"file_small_{i}", "512K") for i in range(1, 20)]
        loss_rates = [0.0, 0.25, 0.5, 1.0, 2.0, 3.0]

    names = utils.create_mixed_download_files(specs)

    utils.run_benchmark_grid(
        param_name="loss_pct",
        param_values=loss_rates,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda loss: utils.configure_network(
            bandwidth="100mbit",
            rtt_ms=40.0,
            loss_pct=loss,
            containers=containers,
        ),
        run_single=lambda tool, _loss: utils.tool_download(
            tool,
            names,
            parallel_max=len(names),
            timeout=args.timeout,
        ),
    )


if __name__ == "__main__":
    main()

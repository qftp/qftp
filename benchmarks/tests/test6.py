"""Test 6: Head-of-Line (HoL) blocking on multiplexed mixed-size files under symmetric
bidirectional packet loss (100 Mbit/s, 40 ms true RTT).

Measures both:
- `total`: total elapsed time until all files (1 large + N small) complete, and
- `small`: elapsed time until all small files complete (isolating how TCP HoL blocking
  stalls concurrent small streams behind packet loss on the large stream, whereas QUIC
  delivers independent streams without cross-stream blocking).

Note: `loss_pct` is applied symmetrically to both server egress (downlink) and client
egress (uplink).
"""

import utils


def main():
    args = utils.parse_benchmark_args(
        "Test 6: Mixed multi-file multiplexed transfer under symmetric packet loss (HoL blocking)",
        default_output="results6.csv",
        default_timeout=180.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)

    if args.quick:
        specs = [("file_large", "4M")] + [(f"file_small_{i}", "256K") for i in range(1, 10)]
        loss_rates = [0.0, 1.0, 2.0]
    else:
        specs = [("file_large", "10M")] + [(f"file_small_{i}", "256K") for i in range(1, 20)]
        loss_rates = [0.0, 0.5, 1.0, 2.0, 3.0]

    names = utils.create_mixed_download_files(specs)
    small_names = [name for name, _ in specs if name.startswith("file_small_")]

    def _run(tool: str, _loss: float) -> tuple[dict[str, float] | None, str]:
        elapsed, file_times, err = utils.tool_download_with_file_times(
            tool,
            names,
            parallel_max=len(names),
            timeout=args.timeout,
        )
        if elapsed is None:
            return None, err
        small_done = max(
            (file_times[n] for n in small_names if n in file_times),
            default=elapsed,
        )
        return {"total": elapsed, "small": small_done}, ""

    utils.run_benchmark_grid_multi(
        param_name="loss_pct",
        param_values=loss_rates,
        metric_names=["total", "small"],
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda loss: utils.configure_network(
            bandwidth="100mbit",
            rtt_ms=40.0,
            loss_pct=loss,
            containers=containers,
        ),
        run_single=_run,
    )


if __name__ == "__main__":
    main()

"""Test 5: Random (Bernoulli) vs. Bursty (Gilbert-Elliott) symmetric bidirectional
packet loss on a single-file download (100 Mbit/s, 30 ms true RTT).

Note: `loss_pct` and `gemodel` are applied symmetrically to both server egress
(downlink) and client egress (uplink), modeling a bidirectional lossy link.
"""

import utils

LOSS_PROFILES: dict[str, dict] = {
    "0%": {"loss_pct": 0.0},
    "random_0.5%": {"loss_pct": 0.5},
    "random_1%": {"loss_pct": 1.0},
    "random_2%": {"loss_pct": 2.0},
    "random_5%": {"loss_pct": 5.0},
    # Gilbert-Elliott burst loss: r=24.75% / 24.5% gives mean burst ~4 consecutive dropped packets
    # with steady-state average loss p/(p+r) matching 1.0% and 2.0% per direction respectively.
    "burst_1%_len4": {"gemodel": (0.25, 24.75)},
    "burst_2%_len4": {"gemodel": (0.50, 24.50)},
}


def main():
    args = utils.parse_benchmark_args(
        "Test 5: Single-file download time under symmetric random vs. bursty packet loss",
        default_output="results5.csv",
        default_timeout=180.0,
    )
    containers = utils.containers_for_tools(args.selected_tools)
    utils.create_download_files(1, "5M" if args.quick else "20M")

    profile_names = (
        ["0%", "random_1%", "burst_1%_len4"]
        if args.quick
        else list(LOSS_PROFILES.keys())
    )

    utils.run_benchmark_grid(
        param_name="loss_profile",
        param_values=profile_names,
        selected_tools=args.selected_tools,
        reps=args.reps,
        output_csv=args.output,
        setup_point=lambda name: utils.configure_network(
            bandwidth="100mbit",
            rtt_ms=30.0,
            containers=containers,
            **LOSS_PROFILES[name],
        ),
        run_single=lambda tool, _name: utils.tool_download(
            tool, ["file_1"], timeout=args.timeout
        ),
    )


if __name__ == "__main__":
    main()

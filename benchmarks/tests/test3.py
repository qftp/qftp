import utils

utils.create_download_files(10, "10M")
names = [f"file_{i}" for i in range(1, 11)]
bandwidths = ["20mbit", "50mbit", "100mbit", "250mbit", "500mbit", "750mbit", "1gbit"]
times = []

for bandwidth in bandwidths:
    utils.net_cleanup()
    utils.tc_add_download_all(f"root cake bandwidth {bandwidth} rtt 20ms besteffort")

    print(f'Testing {bandwidth}...')
    run_times = {}
    for tool in utils.tools:
        time_sec, out = utils.tool_download(tool, names)
        if out:
            print(out)
        run_times[tool] = time_sec
    times.append(run_times)

print("bandwidth," + ",".join(f"{t}(s)" for t in utils.tools))
for i, bandwidth in enumerate(bandwidths):
    row = ",".join(str(times[i][t]) for t in utils.tools)
    print(f'{bandwidth},{row}')

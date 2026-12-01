import utils

utils.create_download_files(10, "10M")
names = [f"file_{i}" for i in range(1, 11)]
rtts = ["100us", "1ms", "10ms", "30ms", "100ms", "300ms", "10s"]
times = []

for rtt in rtts:
    utils.net_cleanup()
    utils.tc_add_download_all(f"root cake bandwidth 1gbit rtt {rtt}")

    print(f'Testing {rtt}...')
    run_times = {}
    for tool in utils.tools:
        time_sec, out = utils.tool_download(tool, names)
        if out:
            print(out)
        run_times[tool] = time_sec
    times.append(run_times)

print("rtt," + ",".join(f"{t}(s)" for t in utils.tools))
for i, rtt in enumerate(rtts):
    row = ",".join(str(times[i][t]) for t in utils.tools)
    print(f'{rtt},{row}')

import utils

utils.net_cleanup()
utils.tc_add_download_all("root cake bandwidth 1gbit rtt 20ms besteffort")

file_counts = [1, 2, 5, 8, 10, 15, 25, 50]
times = []
for count in file_counts:
    print(f'Testing {count} files...')
    utils.create_download_files(count, "100M")
    names = [f"file_{i}" for i in range(1, count + 1)]
    run_times = {}
    for tool in utils.tools:
        time_sec, out = utils.tool_download(tool, names)
        if out:
            print(out)
        run_times[tool] = time_sec
    times.append(run_times)

print("file count," + ",".join(f"{t}(s)" for t in utils.tools))
for i, count in enumerate(file_counts):
    row = ",".join(str(times[i][t]) for t in utils.tools)
    print(f'{count},{row}')

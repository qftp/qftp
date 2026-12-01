import utils

utils.net_cleanup()
utils.tc_add_download_all("root cake bandwidth 1gbit rtt 10ms besteffort")

file_sizes = ["1M", "10M", "50M", "100M", "250M", "500M", "1G", "2G", "5G"]
times = []
for size in file_sizes:
    print(f'Testing {size}...')
    utils.create_download_files(1, size)
    print("Generated files")
    run_times = {}
    for tool in utils.tools:
        time_sec, out = utils.tool_download(tool, ["file_1"])
        print(f"{tool} done")
        if out:
            print(out)
        run_times[tool] = time_sec
    times.append(run_times)

print("file size," + ",".join(f"{t}(s)" for t in utils.tools))
for i, size in enumerate(file_sizes):
    row = ",".join(str(times[i][t]) for t in utils.tools)
    print(f'{size},{row}')

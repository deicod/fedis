"""Sample the two local services started by baseline.sh."""

import os
import subprocess
import sys
import time
from pathlib import Path

server = Path("/proc") / sys.argv[1]
container = Path("/proc") / sys.argv[2]
group = Path(
    "/sys/fs/cgroup" + (container / "cgroup").read_text().strip().split("::")[1]
)
url = "http://127.0.0.1:8080/api/v2/instance"


def cpu():
    stat = (server / "stat").read_text().split()
    fedis = (int(stat[13]) + int(stat[14])) / os.sysconf("SC_CLK_TCK")
    usage = dict(line.split() for line in (group / "cpu.stat").read_text().splitlines())
    return fedis, int(usage["usage_usec"]) / 1e6


def sample():
    rss = int((server / "stat").read_text().split()[23]) * os.sysconf("SC_PAGE_SIZE")
    memory = int((group / "memory.current").read_text())
    sessions = 0
    for pid in (group / "cgroup.procs").read_text().split():
        try:
            title = (Path("/proc") / pid / "cmdline").read_bytes()
        except (FileNotFoundError, ProcessLookupError):
            continue  # Backend exited during the sample.
        sessions += title.startswith(b"postgres: fedis_runtime ")
    return rss, memory, sessions


def measure(clients):
    if clients:
        command = [
            "wrk",
            "-t1",
            f"-c{clients}",
            "-s",
            "docs/experiments/baseline.lua",
            url,
        ]
        subprocess.run(command + ["-d3s"], check=True, timeout=8)
        command += ["-d10s"]
    else:
        time.sleep(3)
        command = ["sleep", "10"]

    before = cpu()
    start = time.monotonic()
    samples = []
    with subprocess.Popen(command) as load:
        try:
            while load.poll() is None:
                if time.monotonic() - start > 15:
                    raise RuntimeError("load generator stalled")
                samples.append(sample())
                time.sleep(0.1)
            if load.returncode:
                raise RuntimeError("load generator failed")
        finally:
            if load.poll() is None:
                load.kill()
    elapsed = time.monotonic() - start
    app, db = [(end - begin) * 100 / elapsed for begin, end in zip(before, cpu())]
    rss, memory, peak = map(max, zip(*samples))
    if not peak:
        raise RuntimeError("no runtime sessions visible")
    print(
        f"clients={clients} CPU(Fedis/PG)={app:.2f}/{db:.2f}% "
        f"peak MiB={rss / 2**20:.1f}/{memory / 2**20:.1f} sessions={peak}",
        flush=True,
    )


subprocess.run(
    [
        "curl",
        "--noproxy",
        "*",
        "-fsS",
        "--retry-connrefused",
        "--retry",
        "4",
        "--retry-delay",
        "1",
        "--max-time",
        "2",
        url,
    ],
    check=True,
)
print(flush=True)
for count in (0, 1, 32):
    measure(count)

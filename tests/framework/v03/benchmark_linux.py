"""Independent Linux process censuses and resident memory measurements for T01."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from typing import NamedTuple
import re
import tempfile
import threading
import time


EXECUTED = re.compile(rb"^execve(?:at)?\(.*\)\s+= 0$", re.MULTILINE)


class Launches(NamedTuple):
    total: int
    matched: int


@contextmanager
def trace(host, marker=b""):
    """Count successful execs by distinct PID. An env shebang can exec twice in one PID."""
    command = host.command
    with tempfile.TemporaryDirectory(dir=host.root) as directory:
        prefix = Path(directory) / "exec"
        seen = set()

        def launches(*, service=False):
            before = len(seen)
            matches = 0
            for path in prefix.parent.iterdir():
                if path in seen or not path.stat().st_size:
                    continue
                executed = EXECUTED.search(path.read_bytes())
                if executed:
                    seen.add(path)
                    if marker in executed.group():
                        matches += 1
            if service:
                assert prefix.with_suffix(f".{host.process.pid}") in seen
            return Launches(len(seen) - before, matches)

        host.command = ["strace", "-D", "-ff", "-qq", "-s", "0", "-e", "trace=execve,execveat",
                        "-e", "signal=none", "-o", str(prefix), "--", *command]
        try:
            yield launches
        finally:
            host.command = command


def cli_peak(host, invoke):
    """GNU time reports the largest individual RSS, not the simultaneous sum."""
    command = host.command
    output = host.root / "maximum-rss.txt"
    host.command = ["/usr/bin/time", "-f", "%M", "-o", str(output), "--", *command]
    try:
        peaks = []
        for _ in range(3):
            invoke()
            peaks.append(int(output.read_text()))
        return max(peaks)
    finally:
        host.command = command


def tree(pid):
    """Threads can each spawn children. Tolerate a short-lived helper exiting mid-read."""
    root = Path("/proc") / str(pid)
    try:
        fields = {row.split(":")[0]: int(row.split()[1]) for row in (root / "status").read_text().splitlines()
                  if row.startswith(("VmRSS:", "VmHWM:"))}
        if fields:
            yield pid, fields["VmRSS"], fields["VmHWM"]
        children = set()
        for tasks in (root / "task").glob("*/children"):
            try:
                children.update(map(int, tasks.read_text().split()))
            except (FileNotFoundError, ProcessLookupError):
                continue
        for child in children:
            yield from tree(child)
    except (FileNotFoundError, ProcessLookupError):
        return


def idle(host, node):
    # Wait for a just-completed helper to exit. Only Cordis should persist.
    deadline = time.monotonic() + 5
    while True:
        processes = list(tree(host.process.pid))
        if len(processes) == 1 + int(node is not None):
            break
        if time.monotonic() > deadline:
            raise AssertionError("Unexpected resident process count")
        time.sleep(.01)
    if node:
        assert (Path("/proc") / str(processes[-1][0]) / "exe").samefile(node)
    return processes


def memory(host, invoke, node=None):
    """Measure outside latency runs. VmHWM is per process. Tree RSS is a sampled lower bound."""
    initial = idle(host, node)
    samples = []
    done = threading.Event()

    def sample():
        while True:
            rows = list(tree(host.process.pid))
            samples.append((sum(row[1] for row in rows), len(rows) - 1))
            if done.wait(.002):
                break

    with ThreadPoolExecutor(max_workers=1) as pool:
        monitor = pool.submit(sample)
        try:
            for _ in range(3):
                invoke()
        finally:
            done.set()
            monitor.result()
    after = idle(host, node)
    assert [p[0] for p in initial] == [p[0] for p in after]
    assert samples
    return {
        "resident_processes": len(initial) - 1,
        "idle_host_rss_kib": initial[0][1],
        "idle_node_rss_kib": initial[1][1] if node else 0,
        "idle_tree_rss_kib": sum(row[1] for row in initial),
        "host_high_water_kib": after[0][2],
        "node_high_water_kib": after[1][2] if node else 0,
        "sampled_peak_tree_rss_kib": max(row[0] for row in samples),
        "sampled_peak_children": max(row[1] for row in samples),
        "samples": len(samples),
    }

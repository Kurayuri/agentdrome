"""Compare one provider at a time, keeping R01's CLI and HTTP call boundaries."""
from time import perf_counter_ns, sleep

from baseline_bench import report, resident, startup
from baseline_seed import CASES, install, verify
from benchmark_inputs import digest, install_cordis
from benchmark_linux import cli_peak, idle, memory, trace


MIGRATED = {"routing-fixed": "routing.compare", "kicker": "kicker.check", "lmfpd": "lmfpd.inspect"}
DOUBLE = "example.double"


def latency(samples):
    return dict(report(samples), samples_ns=samples)


def measure(call, repeats):
    samples = []
    for _ in range(repeats):
        start = perf_counter_ns()
        result = call()
        samples.append(perf_counter_ns() - start)
        verify(*result)
    return latency(samples)


def counts(host, cli, capability, marker, cold, warm):
    """Replicate all read operations on traced processes, independently of timings."""
    fresh = []
    with trace(host) as launches:
        for _ in range(cold):
            verify(*cli())
            fresh.append(launches().total - 1)
    assert min(fresh) >= 0
    hot, provider = [], []
    with trace(host, marker) as launches, resident(host) as invoke:
        # The endpoint is published just before worker::replay starts its
        # initial poll. Count that separately, then mirror the timed warmup.
        sleep(.2)
        startup_count = launches(service=True).total - 1
        verify(capability, invoke(capability, CASES[capability]))
        warmup = launches().total
        for _ in range(warm):
            verify(capability, invoke(capability, CASES[capability]))
            step = launches()
            hot.append(step.total)
            provider.append(step.matched)
    return dict(fresh_cli=fresh, startup=startup_count, warmup=warmup,
                resident_http=hot, resident_provider=provider)


def direct(host, build, label, node, package, cold, warm):
    capability = MIGRATED.get(label, DOUBLE)
    case = CASES[capability]
    # The host also polls telemetry.destinations every four seconds. Keep
    # interval totals and independently count each actual ProcessV1 provider.
    marker = b""
    if label in ("python-v1", "rust-v1"):
        program = build.python if label == "python-v1" else build.rust
        install(host, program)
        marker = b"/installed/" + digest(program).encode()
    elif not build.candidate:
        marker = b"/agentdrome-" + label.encode()
    elif label == "cordis":
        install_cordis(host, node, package)
    static = build.candidate and label in MIGRATED
    bridge = label == "cordis"
    backend = "static" if static else "cordis" if bridge else "process_v1"

    def cli():
        return capability, host.invoke(capability, case["input"], app=case.get("app"))

    boot = latency(startup(host, cold))
    fresh = measure(cli, cold)
    with resident(host) as invoke:
        def call():
            return capability, invoke(capability, case)

        verify(*call())
        persistent = node if bridge else None
        pids = [row[0] for row in idle(host, persistent)]
        hot = measure(call, warm)
        assert pids == [row[0] for row in idle(host, persistent)]
        usage = memory(host, lambda: verify(*call()), persistent)
    usage["fresh_cli_peak_kib"] = cli_peak(host, lambda: verify(*cli()))
    launches = counts(host, cli, capability, marker, cold, warm)
    expected = 0 if static or bridge else 1
    assert launches["resident_provider"] == [expected] * warm, (label, launches)
    if static:
        assert launches["fresh_cli"] == [0] * cold, (label, launches)
    return dict(backend=backend, capability=capability, serve_startup=boot,
                fresh_cli=fresh, resident_http=hot, memory=usage, extra_processes=launches)

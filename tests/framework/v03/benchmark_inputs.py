"""Trusted local T01 inputs. Only two verified release archives form a comparison."""
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import platform
import runpy
import shutil
import subprocess
import sys
import tarfile

from support import ROOT


INVENTORY = json.loads((ROOT / "docs/v0.3/baseline-inventory.json").read_bytes())
BUILTINS = {"routing-fixed", "kicker", "lmfpd"}
PYTHON = ROOT / "examples/minimal/python.py"
NATIVE = "agentdrome-example-rust"


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1 << 20), b""):
            value.update(block)
    return value.hexdigest()


def check_release_programs(files):
    """The Linux release profile strips symbols. Reject mixing in ordinary dev outputs."""
    programs = []
    for path in files:
        with path.open("rb") as stream:
            if stream.read(4) == b"\x7fELF":
                programs.append(path)
    if not programs:
        raise ValueError("No Linux release executables")
    headers = subprocess.check_output(
        ["readelf", "-hSW", *programs], env={"LC_ALL": "C", "PATH": "/usr/bin:/bin"}, text=True)
    machines = [row.split(":", 1)[1].strip() for row in headers.splitlines()
                if row.strip().startswith("Machine:")]
    if machines != ["Advanced Micro Devices X86-64"] * len(programs):
        raise ValueError("Expected Linux x86_64 programs throughout")
    if ".debug_info" in headers or ".symtab" in headers:
        raise ValueError("Found an unstripped program. Use the release profile for both packages")


@dataclass(frozen=True)
class Build:
    binary: Path
    python: Path
    rust: Path
    candidate: bool
    inventory: dict


def release(root, archive, sha256, *, candidate):
    if digest(archive) != sha256:
        raise ValueError("Release archive does not match the trusted SHA-256")
    root.mkdir(mode=0o700)
    with tarfile.open(archive, "r:gz") as bundle:
        if any(not (item.isdir() or item.isfile()) for item in bundle):
            raise ValueError("Unexpected archive entry")
        bundle.extractall(root, filter="data")
    directory, = root.iterdir()
    sums = directory / "SHA256SUMS"
    expected = {line[66:]: line[:64] for line in sums.read_text().splitlines()}
    files = [p for p in directory.rglob("*") if p.is_file()]
    actual = {str(p.relative_to(directory)): digest(p) for p in files if p != sums}
    if actual != expected or len(expected) != len(sums.read_text().splitlines()):
        raise ValueError("Archive contents differ from SHA256SUMS")
    check_release_programs(files)
    info = dict(profile="release", archive_sha256=sha256, archive_bytes=archive.stat().st_size,
                manifest_sha256=digest(sums), installed_bytes=sum(p.stat().st_size for p in files),
                installed_files=len(files))
    if candidate:
        marker = json.loads((directory / "agentdrome-builtins.json").read_bytes())
        assert marker["format"] == 1 and marker["host_sha256"] == actual["agentdrome"]
        assert set(marker["plugins"]) == BUILTINS
        assert all("agentdrome-" + name not in actual for name in BUILTINS)
    else:
        assert all(value == INVENTORY[key] for key, value in info.items() if key in INVENTORY)
        assert actual["agentdrome"] == INVENTORY["programs"]["agentdrome"]["sha256"]
    examples = directory / "examples/minimal"
    return Build(directory / "agentdrome", examples / "python.py", examples / NATIVE, candidate, info)


def development(binary):
    return Build(binary, PYTHON, binary.with_name(NATIVE), True, {"profile": "development-only"})


def describe(build):
    directory = build.binary.parent
    assert digest(build.python) == digest(PYTHON)
    result = dict(build.inventory, host_sha256=digest(build.binary), host_bytes=build.binary.stat().st_size,
                  python_sha256=digest(build.python), rust_sha256=digest(build.rust),
                  filter_sha256=digest(directory / "agentdrome-filter-events"))
    if build.candidate:
        runtime = directory / "runtime/cordis"
        versions = json.loads((runtime / "package-lock.json").read_bytes())["packages"]
        result.update(cordis=versions["node_modules/@deepseek-ai/cordis"]["version"],
                      runtime_manifest_sha256=digest(runtime / "SHA256SUMS"),
                      runtime_bytes=sum(p.stat().st_size for p in runtime.rglob("*") if p.is_file()))
    return result


def measurement_inputs():
    """Record the helpers that actually control sampling, state and the mock stream."""
    framework = Path(__file__).resolve().parents[1]
    modules = set()
    for loaded in tuple(sys.modules.values()):
        filename = getattr(loaded, "__file__", None)
        if isinstance(filename, str) and filename.endswith(".py"):
            file = Path(filename).resolve()
            if file.is_relative_to(framework):
                modules.add(file)
    modules.update(ROOT / name for name in (
        "examples/minimal/python.py", "packages/cordis-sdk/build.mjs",
        "packages/cordis-sdk/index.d.mts", "packages/cordis-sdk/index.mjs",
        "packages/cordis-sdk/manifest.mjs", "packages/cordis-sdk/package.json",
        "apps/web/package-lock.json", "apps/web/node_modules/typescript/lib/typescript.js",
    ))
    return {str(file.relative_to(ROOT)): digest(file) for file in sorted(modules)}


def environment(node, root):
    version = subprocess.check_output([node, "--version"], env={"HOME": str(root)}, text=True).strip()
    if not version.startswith("v24."):
        raise ValueError("AGENTDROME_NODE_BIN must be a local Node.js 24 executable")
    # support.Host uses the restricted PATH below for /usr/bin/env python3.
    # Its v1 interpreter can differ from the driver selected by the shell.
    python = Path(shutil.which("python3", path="/usr/bin:/bin")).resolve(strict=True)
    interpreter = subprocess.check_output([python, "--version"], text=True).strip()
    return dict(kernel=platform.release(), machine=platform.machine(), python=platform.python_version(),
                python_sha256=digest(Path(sys.executable)), python_v1=interpreter,
                python_v1_sha256=digest(python), inputs=measurement_inputs(),
                libc=platform.libc_ver(), node=version, node_sha256=digest(node),
                cpu=next(row.split(":", 1)[1].strip() for row in Path("/proc/cpuinfo").read_text().splitlines()
                         if row.startswith("model name")), affinity=sorted(os.sched_getaffinity(0)),
                strace=subprocess.check_output(["strace", "-V"], text=True).splitlines()[0],
                vectors_sha256=digest(Path(__file__).with_name("baseline_vectors.json")),
                scripts={p.name: digest(p) for p in Path(__file__).parent.glob("benchmark*.py")})


TYPESCRIPT = """import { definePlugin } from '@agentdrome/cordis-sdk'
import manifest from './manifest.json' with { type: 'json' }

export const apply = definePlugin(manifest, ctx => {
  ctx.ad.handle<{ value: number }>('example.double', ({ value }) => ({ doubled: value * 2 }))
})
"""


def cordis_package(node, root):
    """Use the same v1 schema and the checked-out offline SDK, outside the timed interval."""
    manifest = dict(runpy.run_path(str(PYTHON))["MANIFEST"], id="bench-cordis", name="Benchmark")
    source = root / "index.mts"
    source.write_text(TYPESCRIPT)
    (root / "manifest.json").write_text(json.dumps(manifest))
    compiled = root / "compiled"
    subprocess.run([node, ROOT / "packages/cordis-sdk/build.mjs", source, "--output", compiled],
                   check=True, timeout=60, cwd=root, env={"HOME": str(root)}, stdout=subprocess.DEVNULL)
    package = root / "package"
    package.mkdir(mode=0o700)
    entry = package / "plugin.mjs"
    shutil.copyfile(compiled / entry.name, entry)
    entry.chmod(0o600)
    descriptor = package / "manifest.json"
    descriptor.write_text(json.dumps({
        "format": 1, "id": "benchmark", "version": "1.0.0", "minimum_host": "0.2.1",
        "components": [{"runtime": "cordis", "entry": entry.name, "manifest": manifest}],
        "resources": [{"path": entry.name, "sha256": digest(entry)}],
    }))
    descriptor.chmod(0o600)
    return package


def install_cordis(host, node, package):
    host.env["AGENTDROME_NODE_BIN"] = str(node)
    command = ("plugin", "package", "install", package)
    preview = host.json(*command)
    assert host.json(*command, "--trust", "--apply", "--expect", preview["confirmation"])["applied"]
    host.json("plugin", "enable", "bench-cordis", "--apply")

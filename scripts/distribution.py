"""Build native v1 programs first, then compile their identities into the host."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
DEFAULTS = ROOT / "apps/agentdrome/bundled.txt"
MAX_FRAME = 8 * 1024 * 1024
BUILTINS = ("kicker", "lmfpd", "routing-fixed")


def bundled(target_os):
    seen = set()
    for line in DEFAULTS.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        name, _, targets = line.partition(" ")
        if not re.fullmatch("[a-z0-9-]+", name) or name in seen:
            raise SystemExit(f"Invalid or duplicate program in {DEFAULTS}: {name}")
        seen.add(name)
        systems = targets.split(",")
        if targets != "*" and not set(systems) <= {"linux", "windows", "macos"}:
            raise SystemExit(f"Invalid targets for {name}")
        if targets == "*" or target_os in systems:
            yield name


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as src:
        for block in iter(lambda: src.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def manifest(path, name):
    # The native build is trusted. Still keep user configuration, proxy
    # settings and credentials out of discovery, as in the archived v1 build.
    request = b'{"jsonrpc":"2.0","id":1,"method":"manifest","params":{}}\n'
    with tempfile.TemporaryDirectory() as home, tempfile.TemporaryFile() as output:
        env = {"HOME": home, "TMPDIR": home, "LANG": "C.UTF-8", "PATH": os.defpath,
               "AGENTDROME_HOME": home, "AGENTDROME_PLUGIN_DATA": home,
               "AGENTDROME_HOST": str(Path(home) / "absent")}
        if os.name == "nt":
            env.update(SystemRoot=os.environ["SystemRoot"], USERPROFILE=home, TEMP=home, TMP=home)
        try:
            subprocess.run([path], input=request, stdout=output, stderr=subprocess.DEVNULL,
                           check=True, timeout=5, cwd=home, env=env)
            output.seek(0)
            raw = output.read(MAX_FRAME + 1)
            if len(raw) > MAX_FRAME or not raw.endswith(b"\n") or raw.count(b"\n") != 1:
                raise ValueError("invalid frame size or framing")
            frame = json.loads(raw.decode("utf-8"))
        except (ValueError, subprocess.SubprocessError, OSError) as error:
            raise SystemExit(f"Cannot read the v1 manifest from {name}: {error}") from error
    if (not isinstance(frame, dict) or frame.get("jsonrpc") != "2.0"
            or type(frame.get("id")) is not int or frame["id"] != 1
            or "method" in frame or "error" in frame or not isinstance(frame.get("result"), dict)):
        raise SystemExit(f"Invalid v1 manifest reply from {name}")
    result = frame["result"]
    if (result.get("id") != name or type(result.get("protocol")) is not int
            or result["protocol"] != 1 or not isinstance(result.get("capabilities"), list)):
        raise SystemExit(f"Unexpected identity or protocol for {name}")
    return result


def artifacts(output, wanted, *, windows=os.name == "nt"):
    """Use Cargo's package/target pairs, including bins not named after a package."""
    programs = {}
    for record in map(json.loads, output.splitlines()):
        if record["reason"] != "compiler-artifact" or not record.get("executable"):
            continue
        name = record["target"]["name"]
        if wanted.get(name) != record["package_id"] or "bin" not in record["target"]["kind"]:
            continue
        path = Path(record["executable"])
        if (not path.is_absolute() or path.is_symlink() or not path.is_file() or name in programs
                or path.name != name + (".exe" if windows else "")):
            raise SystemExit(f"Expected one regular executable for {name}")
        programs[name] = path
    if programs.keys() != wanted.keys():
        raise SystemExit(f"Missing Cargo executables: {sorted(wanted.keys() - programs.keys())}")
    return programs


def compile_bins(wanted, flags, env):
    args = ["cargo", "build", "--locked", "--message-format=json-render-diagnostics", *flags]
    print("+", *args, flush=True)
    output = subprocess.check_output(args, env=env, cwd=ROOT, encoding="utf-8")
    return artifacts(output, wanted)


def metadata(env):
    output = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
                                     cwd=ROOT, env=env)
    return json.loads(output)


def release_flags():
    """Keep workspace and Cargo cache paths out of distributed panic locations."""
    cargo_home = Path(os.getenv("CARGO_HOME", Path.home() / ".cargo")).resolve()
    remap = [f"--remap-path-prefix={cargo_home}=/cargo", f"--remap-path-prefix={ROOT}=/agentdrome"]
    return ["--release", "--config", "build.rustflags=" + json.dumps(remap, ensure_ascii=False)]


def bind(programs, target, folder):
    """Keep a copy for subsequent fixture builds. Runtime reads only the embedded table."""
    system = {"linux": "linux", "darwin": "macos", "win32": "windows"}[sys.platform]
    items = []
    for name in bundled(system):
        path = programs.get("agentdrome-" + name)
        if not path or path.parent != folder:
            raise SystemExit(f"Missing native default program {name} in {folder}")
        items.append({"id": name, "sha256": digest(path), "manifest": manifest(path, name)})
    if not set(BUILTINS) <= {item["id"] for item in items}:
        raise SystemExit("Missing builtin declarations in the distribution")
    data = {"format": 1, "target": target, "plugins": items, "builtins": list(BUILTINS)}
    raw = json.dumps(data, ensure_ascii=False, sort_keys=True, allow_nan=False, separators=(",", ":"))
    path = folder / "agentdrome-distribution.json"
    encoded = (raw + "\n").encode()
    # An unchanged table should not force Cargo to relink a large release.
    if (path.is_symlink() or not path.is_file()
            or path.stat().st_size != len(encoded) or path.read_bytes() != encoded):
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            staging = Path(tmp) / path.name
            staging.write_bytes(encoded)
            os.replace(staging, path)
    print(f"{target}: bound {len(items)} programs", flush=True)
    return path, items


def build(project, flags=(), *, env=None, target=None, verify=None):
    """Only native builds can discover manifests. Cross checks use Cargo directly."""
    env = dict(os.environ if env is None else env)
    env.pop("AGENTDROME_DISTRIBUTION", None)
    rustc = subprocess.check_output(["rustc", "-vV"], env=env, cwd=ROOT, encoding="utf-8")
    native = next(row.split()[1] for row in rustc.splitlines() if row.startswith("host:"))
    if (target and target != native) or env.get("CARGO_BUILD_TARGET", native) != native:
        raise SystemExit(f"Build the distribution on its native target ({native})")
    folder = Path(project["target_directory"])
    if target or "CARGO_BUILD_TARGET" in env:
        folder /= native
    folder /= "release" if "--release" in flags else "debug"
    wanted = {}
    for pkg in project["packages"]:
        for tool in pkg["targets"]:
            if "bin" not in tool["kind"] or tool.get("required-features"):
                continue
            name = tool["name"]
            if name in wanted:
                raise SystemExit(f"Duplicate binary name {name}")
            wanted[name] = pkg["id"]
    host = {"agentdrome": wanted.pop("agentdrome")}
    programs = compile_bins(wanted, [*flags, "--workspace", "--exclude", "agentdrome", "--bins"], env)
    if verify:
        for path in programs.values():
            verify(path, native)
    table, items = bind(programs, native, folder)
    if sys.platform == "linux":
        # A native host ships the same offline tree in development and in a
        # release. Building it never runs npm, package scripts or Node.
        cordis = runpy.run_path(str(ROOT / "scripts/cordis.py"))
        cordis["build"](folder / "runtime/cordis")
    env["AGENTDROME_DISTRIBUTION"] = str(table)
    programs.update(compile_bins(host, [*flags, "-p", "agentdrome", "--bin", "agentdrome"], env))
    if programs["agentdrome"].parent != folder:
        raise SystemExit("Host and native programs must be built into the same directory")
    if verify:
        verify(programs["agentdrome"], native)
    for item in items:
        if digest(programs["agentdrome-" + item["id"]]) != item["sha256"]:
            raise SystemExit(f"Program changed during build: {item['id']}")
    return programs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["build"])
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--release", action="store_true", help="Use the same release flags as scripts/framework")
    parser.add_argument("--target-dir", type=Path)
    args = parser.parse_args()
    env = os.environ.copy()
    if args.offline:
        env["CARGO_NET_OFFLINE"] = "true"
    if args.target_dir:
        env["CARGO_TARGET_DIR"] = str(args.target_dir.resolve())
    build(metadata(env), release_flags() if args.release else (), env=env)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)

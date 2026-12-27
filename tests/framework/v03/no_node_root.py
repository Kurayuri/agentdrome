"""Linux x86_64 T03. Add real Node 24 to a running system that started without Node.

Use a private filesystem containing just the trusted extracted release, test
inputs, Python and shared libraries. The outer process cannot supply Node
until the real server has verified the v1 and ledger operations.
"""
import argparse
import os
from pathlib import Path
import platform
import select
import shutil
import subprocess
import sys
import sysconfig
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
READY = b"ready for runtime repair\n"
TEST = "test_no_node_keeps_rust_and_ledger_live_and_respects_disable_after_repair"


def inside():
    from package_release import Release, cordis_assets, until

    class MountRepair(Release):
        def setUp(self):
            for tree in ("/usr", "/lib", "/lib64", "/release", "/source"):
                for _, _, files in os.walk(tree):
                    self.assertFalse({"node", "nodejs", "npm", "npx"}.intersection(files))
            self.assertEqual(list(Path("/supply").iterdir()), [])
            self.assertEqual([p.name for p in Path("/usr/bin").iterdir()], ["python3"])
            super().setUp()

        def repair_binary(self):
            self.assertIsNone(shutil.which("node"))
            self.assertIsNone(shutil.which("npm"))
            self.assertEqual(list(Path("/supply").iterdir()), [])
            sys.stdout.buffer.write(READY)
            sys.stdout.flush()
            node = Path("/supply/node")
            until(node.is_file, "Node was not supplied")
            cordis_assets.NODE = str(node)
            cordis_assets.REQUIRE_NODE = True
            return super().repair_binary()

    result = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite([MountRepair(TEST)]))
    if not result.wasSuccessful() or result.skipped:
        raise SystemExit(1)


def launch(release, node, supply):
    version = f"python{sys.version_info.major}.{sys.version_info.minor}"
    library = "/lib/x86_64-linux-gnu"
    loader = "/lib64/ld-linux-x86-64.so.2"
    args = [
        "bwrap", "--unshare-net", "--unshare-pid", "--die-with-parent",
        "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp",
        "--ro-bind", library, library, "--ro-bind", loader, loader,
        "--ro-bind", sysconfig.get_path("stdlib"), "/usr/lib/" + version,
        "--ro-bind", sys.executable, "/usr/bin/python3",
        "--ro-bind", release, "/release", "--ro-bind", supply, "/supply",
        "--clearenv", "--setenv", "HOME", "/tmp", "--setenv", "LANG", "C.UTF-8",
        "--setenv", "PATH", "/usr/bin", "--setenv", "AGENTDROME_TEST_EXAMPLES", "/release/examples",
    ]
    for source in [
        "scripts/cordis.py", "packages/cordis-sdk/index.mjs", "plugins/telemetry/src/tests/v3.sql",
        "tests/framework/support.py",
        *("tests/framework/v03/" + name + ".py" for name in
          ("no_node_root", "package_release", "rust_sdk", "cordis_assets", "cordis_pipe", "cordis_distribution")),
    ]:
        args.extend(["--ro-bind", ROOT / source, "/source/" + source])
    args.extend(["--chdir", "/tmp", "--", "/usr/bin/python3", "-B",
                 "/source/tests/framework/v03/no_node_root.py", "--inside", "--bin", "/release/agentdrome"])
    with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as runner:
        try:
            readable, _, _ = select.select([runner.stdout], [], [], 120)
            if not readable or runner.stdout.readline() != READY:
                raise RuntimeError("The checks before runtime repair did not complete")
            print("No Node or npm. Both scripts waiting, v1 and ledger verified. Supplying Node now.", flush=True)
            staged = supply.parent / "node"
            shutil.copyfile(node, staged)
            staged.chmod(0o700)
            staged.rename(supply / "node")
            if runner.wait(timeout=120):
                raise RuntimeError("Runtime repair failed")
        finally:
            if runner.poll() is None:
                runner.kill()
                runner.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, required=True, help="verified extracted Linux package")
    parser.add_argument("--node", type=Path, default=os.getenv("AGENTDROME_NODE_BIN") or shutil.which("node"))
    args = parser.parse_args()
    if not __debug__ or sys.platform != "linux" or platform.machine() != "x86_64" or not shutil.which("bwrap"):
        parser.error("Use Linux x86_64 with bubblewrap, Debian-style glibc paths and Python assertions enabled")
    release = args.release.resolve(strict=True)
    if not args.node or not (release / "agentdrome-builtins.json").is_file():
        parser.error("Provide Node.js 24 and a trusted Linux release directory")
    node = args.node.resolve(strict=True)
    subprocess.run(["sha256sum", "--check", "--quiet", "SHA256SUMS"], cwd=release, check=True)
    with tempfile.TemporaryDirectory(prefix="agentdrome-runtime-") as temp:
        supply = Path(temp) / "supply"
        supply.mkdir(mode=0o700)
        launch(release, node, supply)
    print("Runtime restored. Disabled script stayed stopped and ledger survived restart.")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--inside"] and ROOT == Path("/source"):
        inside()
    else:
        main()

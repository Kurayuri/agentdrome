"""Disposable, offline Linux release copies shared by M01 and M02."""
import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import sys
import tempfile
import traceback
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import support

# Independent pins on the complete unpacked inventories, not just the hosts.
# R01 is the release recorded in docs/v0.3/baseline-inventory.json.
R01 = "a81213194551c9651d545e5a26fe8f261f0926ca5258af3ec3ce12016866ecae"
LEGACY = "75ea74a98b89caf7670eb9970830caf32c9d44a951471d24c37c0d329f900217"
LINKED = ["kicker", "lmfpd", "routing-fixed"]


def digest(data):
    if not isinstance(data, bytes):
        data = json.dumps(data, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(data).hexdigest()


def sha(path):
    with path.open("rb") as stream:
        checksum = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(chunk)
        return checksum.hexdigest()


def release(source, root, expected=None):
    """Copy only regular files. Never execute the supplied installation in place."""
    source = source.resolve(strict=True)
    root.mkdir(mode=0o700)
    sums = source / "SHA256SUMS"
    hashes = {}
    if sums.is_file():
        assert not sums.is_symlink()
        pin = sha(sums)
        assert expected is None or pin == expected, "Wrong historical release"
        for line in sums.read_text().splitlines():
            checksum, name = line.split("  ", 1)
            assert name not in hashes and len(checksum) == 64
            hashes[name] = checksum
        assert sha(sums) == pin
        files = set()
        for file in source.rglob("*"):
            assert not file.is_symlink() and (file.is_file() or file.is_dir())
            if file.is_file() and file != sums:
                files.add(file.relative_to(source).as_posix())
        assert files == hashes.keys(), "Incomplete or unlisted release content"
        if expected is None:
            marker = source / "agentdrome-builtins.json"
            assert json.loads(marker.read_text()) == {
                "format": 1, "host_sha256": hashes["agentdrome"], "plugins": LINKED}
            assert all("agentdrome-" + name not in hashes for name in LINKED)
        kind = "archive"
    else:
        # Developer builds retain the three standalone comparison programs.
        # The running host copy deliberately does not receive them or the index.
        assert expected is None, "Historical hosts require a frozen release"
        index = source / "agentdrome-distribution.json"
        data = json.loads(index.read_text())
        assert data["format"] == 1 and data["builtins"] == LINKED
        hashes = {"agentdrome": sha(source / "agentdrome")}
        for entry in data["plugins"]:
            name = "agentdrome-" + entry["id"]
            assert name == Path(name).name and name not in hashes
            if entry["id"] not in LINKED:
                hashes[name] = entry["sha256"]
        hashes["agentdrome-filter-store"] = sha(source / "agentdrome-filter-store")
        pin, kind = sha(index), "development-index"
    for name, expected_hash in hashes.items():
        src, dst = source / name, root / name
        assert src.is_file() and not src.is_symlink()
        dst.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        shutil.copyfile(src, dst)
        dst.chmod(0o700 if os.access(src, os.X_OK) else 0o600)
        assert sha(dst) == expected_hash, "Release checksum mismatch"
    return root / "agentdrome", dict(layout=kind, inventory_sha256=pin, host_sha256=hashes["agentdrome"])


def read(host, relative, sql, parameters=()):
    file = host.home / relative
    with closing(sqlite3.connect(file.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute(sql, parameters).fetchall()


def registry(host):
    (raw,), = read(host, "host.sqlite3", "SELECT v FROM kv WHERE k='registry'")
    return json.loads(raw)


def switch(host, program):
    assert host.process is None, "Version switches require a stopped host"
    host.command[0] = str(program)


class Rehearsal:
    def __init__(self, root, inputs):
        self.root = root
        self.hosts = []
        self.report = {"inputs": {}, "checks": []}
        for name, (folder, pin) in inputs.items():
            program, metadata = release(folder, root / name, pin)
            setattr(self, name, program)
            self.report["inputs"][name] = metadata

    def create(self, name, role="standalone", *, program=None):
        with patch.object(support, "BIN", program or self.r01):
            host = support.Host(self.root, name, role)
        self.hosts.append(host)
        return host

    def record(self, case, **metrics):
        self.report["checks"].append({"case": case, **metrics})
        print(case, "PASS", flush=True)


def run(title, exercise):
    parser = argparse.ArgumentParser(description=title, epilog="Pass the candidate as --bin PATH.")
    parser.add_argument("--baseline", type=Path, default=os.getenv("AGENTDROME_BASELINE_DIR"))
    parser.add_argument("--legacy", type=Path, default=os.getenv("AGENTDROME_OLD_HOST"))
    parser.add_argument("--output", type=Path, help="new file for sanitized evidence")
    args = parser.parse_args()
    if not __debug__ or sys.platform != "linux" or not args.baseline or not args.legacy:
        parser.error("Linux, Python assertions, --baseline DIR and --legacy PATH are required")
    if args.output and args.output.exists():
        parser.error("Output already exists")
    inputs = {"legacy": (args.legacy.parent, LEGACY), "r01": (args.baseline, R01),
              "candidate": (support.BIN.parent, None)}
    assert args.legacy.name == support.BIN.name == "agentdrome"
    with tempfile.TemporaryDirectory(prefix="agentdrome-migration-") as directory:
        rehearsal = Rehearsal(Path(directory).resolve(), inputs)
        try:
            exercise(rehearsal)
        except Exception as error:
            # Do not print CLI arguments, paths, peer identities, or payloads.
            frames = traceback.extract_tb(error.__traceback__)
            rehearsal.report["failure"] = dict(kind=type(error).__name__,
                locations=[f"{Path(frame.filename).name}:{frame.lineno}" for frame in frames])
        finally:
            for host in reversed(rehearsal.hosts):
                host.stop()
    text = json.dumps(rehearsal.report, indent=2, sort_keys=True)
    if args.output:
        with args.output.open("x") as stream:
            print(text, file=stream)
    print(text)
    if "failure" in rehearsal.report:
        raise SystemExit(1)

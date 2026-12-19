"""Download the stable SSH language server using the App's public release feed."""

import base64
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
from urllib.parse import quote

from . import agy_hub as hub, proxy

RELEASES = "https://antigravity-hub-auto-updater-974169037036.us-central1.run.app/releases"
STORAGE = "https://storage.googleapis.com"
BUCKET = "antigravity-public"


def fetch(url, env, output=None, size=None):
    # Pass proxy settings only through the environment. Do not read ~/.curlrc.
    cmd = [
        "curl",
        "-q",
        "--fail",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "12",
        "--retry",
        "3",
        "--speed-limit",
        "1024",
        "--speed-time",
        "60",
    ]
    if output is None:
        cmd.extend(["--max-time", "30", "--max-filesize", "1048576"])
    else:
        cmd.extend(
            [
                "--retry-all-errors",
                "--max-time",
                "1800",
                "--max-filesize",
                str(size),
                "--output",
                str(output),
            ]
        )
    # curl writes its live transfer meter to stderr. Keep redirected logs quiet.
    progress = output is not None and sys.stderr.isatty()
    if not progress:
        cmd.append("--silent")
    result = subprocess.run(
        [*cmd, url], stdout=subprocess.PIPE, stderr=None if progress else subprocess.PIPE, env=env
    )
    if result.returncode:
        raise RuntimeError(
            f"Official download request failed (curl exit {result.returncode}). Check your connection or --proxy."
        )
    if output is None:
        return json.loads(result.stdout)


def newest(releases):
    if not isinstance(releases, list):
        raise ValueError("Unexpected format for the official release list")
    builds = {}
    for item in releases:
        if not isinstance(item, dict):
            continue
        version = str(item.get("version"))
        if re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) and version != "0.0.0":
            builds.setdefault(version, str(item.get("execution_id")))
    if not builds:
        raise ValueError("The official release list contains no stable version")
    version = max(builds, key=lambda v: tuple(map(int, v.split("."))))
    if not re.fullmatch("[0-9]+", builds[version]):
        raise ValueError("The latest release lacks a valid build ID")
    return version, builds[version]


def checksum(path):
    # Google Cloud Storage reports CRC32C (Castagnoli), not zlib's CRC32.
    # AF_ALG uses the hardware implementation on Linux where available.
    with socket.socket(socket.AF_ALG, socket.SOCK_SEQPACKET) as alg:
        alg.bind(("hash", "crc32c"))
        conn, _ = alg.accept()
        with conn, path.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                conn.sendall(chunk, socket.MSG_MORE)
            conn.send(b"")
            return conn.recv(4)[::-1]


def crc32c(path):
    try:
        return checksum(path)
    except (AttributeError, OSError):
        table = []
        for value in range(256):
            for _ in range(8):
                value = (value >> 1) ^ (0x82F63B78 if value & 1 else 0)
            table.append(value)
        crc = 0xFFFFFFFF
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                for byte in block:
                    crc = table[(crc ^ byte) & 255] ^ (crc >> 8)
        return (crc ^ 0xFFFFFFFF).to_bytes(4, "big")


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def publish(temp, target, digest):
    with hub.install_lock():
        if target.parent.is_symlink() or target.is_symlink() or target.parent.parent.is_symlink():
            raise RuntimeError("Refusing to install through a symbolic link")
        target.parent.mkdir(mode=0o700, exist_ok=True)
        if target.exists():
            if not target.is_file():
                raise RuntimeError("The target is not a regular file")
            if os.access(target, os.X_OK) and sha256(target) == digest:
                print(f"The download matches the installed binary. Keeping {target}")
                return
        temp.chmod(0o755)
        temp.replace(target)
        print(f"Installed {target}")


def update(args):
    arch, _ = hub.architecture()
    if hub.latest() is None:
        print("No compatible SSH Hub is installed. Preparing a first installation.", flush=True)
    env, _ = proxy.child_env(
        args.proxy, disable=bool(getattr(args, "no_proxy", False)), operation="the download"
    )
    version, build = newest(fetch(RELEASES, env))
    obj = f"antigravity-hub/{version}-{build}/unsigned/language_server-linux-{arch}"
    target = hub.ROOT / "bin" / f"{version}-{arch}" / "language_server"
    metadata = fetch(
        f"{STORAGE}/storage/v1/b/{BUCKET}/o/{quote(obj, safe='')}?fields=size,crc32c,generation", env
    )
    try:
        size = int(metadata["size"])
        generation = str(metadata["generation"])
        crc = base64.b64decode(metadata["crc32c"], validate=True)
        if size <= 0 or len(crc) != 4 or not re.fullmatch("[0-9]+", generation):
            raise ValueError
    except (KeyError, TypeError, ValueError) as exc:
        raise ValueError("The release metadata is incomplete. Cannot verify the download.") from exc
    verb = "Would download" if args.dry_run else "Downloading"
    print(
        f"{verb} the latest stable Hub {version}-{arch}, build {build}, {size:,} bytes -> {target}",
        flush=True,
    )
    if args.dry_run:
        return 0
    if target.parent.parent.is_symlink():
        raise RuntimeError("Refusing to write through a symlinked bin directory")
    hub.ROOT.mkdir(mode=0o700, parents=True, exist_ok=True)
    target.parent.parent.mkdir(mode=0o700, exist_ok=True)
    # Stage outside the version directory. Downloads never hold the SSH install lock.
    with tempfile.TemporaryDirectory(prefix=".update-", dir=target.parent.parent) as directory:
        temp = Path(directory) / "download"
        fetch(f"{STORAGE}/{BUCKET}/{obj}?generation={generation}", env, temp, size)
        if temp.stat().st_size != size or not hub.compatible(temp) or crc32c(temp) != crc:
            raise RuntimeError(
                "Size, ELF architecture or CRC32C verification failed. Installed files are unchanged."
            )
        digest = sha256(temp)
        print(f"CRC32C verified. SHA-256 {digest}")
        publish(temp, target, digest)
    print(
        "Hub process state is unchanged. Run agentctl agy hub reload to use the latest installed version."
    )
    return 0

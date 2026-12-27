"""Build the offline Cordis runtime from reviewed files, without Node or npm."""
import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "runtime/cordis"
SUMS = "SHA256SUMS"
FILES = ("bootstrap.mjs", "calls.mjs", "events.mjs", "protocol.mjs", "runtime.mjs", "scope.mjs",
         "package.json", "package-lock.json", "NOTICES.md")
PACKAGES = {
    "@deepseek-ai/cordis": "4.3.0",
    "@deepseek-ai/cosmokit": "1.11.0",
    "@standard-schema/spec": "1.1.0",
}
# Only the builder may replace an older, fully verified file layout. Pin the
# inventory itself, then check every entry and reject extras before staging.
PREVIOUS_LAYOUTS = frozenset({
    "13f315e85762fb1623bc98e592f4153db315e41f94ed43bb448400e41c81c2e7",  # C02
    "551279224f5844dda71bc738c4dc3357bc3a33b0903f67f6dfff4b445178dd5c",  # C01, revised
    "c85963c4c0e90f54dfa8dcc5a1e7042221b00ac9c3c4d99821b99552a69da744",  # C01
    "f685da57fab02a1429cb721d57b676af53df111c9a91d2c162c0cb7a45d58483",  # J01
})


def archive(name):
    return f"vendor/{name[1:].replace('/', '-')}-{PACKAGES[name]}.tgz"


def source_files():
    """The source tarball does not copy a developer's node_modules or caches."""
    files = [*FILES, SUMS, ".gitattributes", *(archive(name) for name in PACKAGES)]
    return [ROOT / "scripts/cordis.py", *(SOURCE / name for name in files)]


def read(path):
    meta = path.lstat()
    if not stat.S_ISREG(meta.st_mode) or meta.st_nlink != 1 or meta.st_size > 4 * 1024 * 1024:
        raise ValueError(f"Expected a single ordinary file: {path}")
    return path.read_bytes()


def package_files(name, record):
    """Only ESM, declarations, package metadata and licenses are shipped."""
    blob = read(SOURCE / archive(name))
    integrity = "sha512-" + base64.b64encode(hashlib.sha512(blob).digest()).decode()
    if (record.get("version") != PACKAGES[name] or record.get("license") != "MIT"
            or record.get("resolved") != "file:" + archive(name)
            or record.get("integrity") != integrity):
        raise ValueError(f"Wrong version, license, source or archive digest for {name}")
    spec = name == "@standard-schema/spec"
    main = "dist/index.js" if spec else "lib/index.js"
    types = "dist/index.d.ts" if spec else "lib/types/index.d.ts"
    required = {main, types, "package.json", "LICENSE"}
    files = {}
    seen = set()
    with tarfile.open(fileobj=io.BytesIO(blob), mode="r:gz") as tar:
        for item in tar:
            path = item.name.removeprefix("package/")
            if (path == item.name or not item.isfile() or item.name in seen
                    or not re.fullmatch(r"[a-zA-Z0-9_./-]+", path)
                    or any(part in {"", ".", ".."} for part in path.split("/"))):
                raise ValueError(f"Invalid archive member in {name}")
            seen.add(item.name)
            if path in required or not spec and re.fullmatch(r"lib/types/[a-z-]+\.d\.ts", path):
                files[path] = tar.extractfile(item).read()
    if not required <= files.keys() or not files["LICENSE"].startswith(b"MIT License"):
        raise ValueError(f"Missing runtime resource for {name}")
    meta = json.loads(files["package.json"])
    if (meta.get("name") != name or meta.get("version") != PACKAGES[name]
            or meta.get("license") != "MIT" or meta["main"].removeprefix("./") != main
            or meta["types"].removeprefix("./") != types or meta.get("type") != "module"
            or meta.get("dependencies", {}) != record.get("dependencies", {})
            or not meta.get("dependencies", {}).keys() <= PACKAGES.keys()):
        raise ValueError(f"Unexpected package metadata for {name}")
    return {f"node_modules/{name}/{path}": body for path, body in files.items()}


def assets():
    if SOURCE.resolve() != SOURCE or (SOURCE / "vendor").is_symlink():
        raise ValueError("Linked runtime inputs are not allowed")
    files = {name: read(SOURCE / name) for name in FILES}
    pkg = json.loads(files["package.json"])
    lock = json.loads(files["package-lock.json"])
    records = lock["packages"]
    deps = {name: "file:" + archive(name) for name in PACKAGES}
    if (lock["lockfileVersion"] != 3 or pkg["engines"] != {"node": "24.x"}
            or pkg["dependencies"] != deps or "scripts" in pkg
            or records.keys() != {"", *("node_modules/" + name for name in PACKAGES)}
            or records[""] != {key: pkg[key] for key in ("name", "version", "engines", "dependencies")}):
        raise ValueError("Runtime dependency lock does not match package.json")
    for name in PACKAGES:
        files.update(package_files(name, records["node_modules/" + name]))
    return files


def checksums(files):
    return {name: hashlib.sha256(files[name]).hexdigest() for name in sorted(files)}


def encode(hashes):
    return "".join(f"{digest}  {name}\n" for name, digest in hashes.items()).encode()


def snapshot(folder, expected):
    """Reject extra files and directories, links, devices and incomplete trees."""
    dirs = {parent.as_posix() for name in expected for parent in Path(name).parents}
    files = {}
    if folder.resolve() != folder.absolute() or not folder.is_dir():
        raise ValueError(f"Expected a runtime directory: {folder}")
    for path in folder.rglob("*"):
        name = path.relative_to(folder).as_posix()
        if path.is_symlink():
            raise ValueError(f"Unexpected link in Cordis runtime: {name}")
        if path.is_dir() and name in dirs:
            continue
        if name not in expected and name != SUMS:
            raise ValueError(f"Unexpected Cordis runtime resource: {name}")
        files[name] = read(path)
    report = files.pop(SUMS, None)
    hashes = checksums(files)
    if files.keys() != expected.keys() or report != encode(hashes):
        raise ValueError("Incomplete or altered Cordis runtime")
    return hashes


def verify(destination):
    expected = checksums(assets())
    if read(SOURCE / SUMS) != encode(expected) or snapshot(Path(destination), expected) != expected:
        raise ValueError("Cordis runtime differs from the reviewed file list")
    return expected


def build(destination):
    """Publish a complete runtime. Only update a previous intact, known file set."""
    folder = Path(destination).absolute()
    files = assets()
    expected = checksums(files)
    report = read(SOURCE / SUMS)
    if report != encode(expected):
        raise ValueError("Runtime inputs changed. Review and update runtime/cordis/SHA256SUMS")
    if folder.is_symlink() or folder.resolve() != folder:
        raise ValueError("Refusing a linked Cordis runtime destination")
    if folder.exists() and any(folder.iterdir()):
        previous = read(folder / SUMS)
        layout = expected
        if hashlib.sha256(previous).hexdigest() in PREVIOUS_LAYOUTS:
            layout = {row[66:]: row[:64] for row in previous.decode("ascii").splitlines()}
        if snapshot(folder, layout) == expected:
            return folder / SUMS
    folder.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder.parent, prefix=".cordis-") as temp:
        stage = Path(temp) / "new"
        for name, body in {**files, SUMS: report}.items():
            path = stage / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body)
            path.chmod(0o644)
        for directory, _, _ in os.walk(stage):
            Path(directory).chmod(0o755)
        if snapshot(stage, expected) != expected:
            raise ValueError("Cordis staging verification failed")
        backup = Path(temp) / "old"
        if folder.exists():
            folder.rename(backup)
        try:
            stage.rename(folder)
        except OSError:
            if backup.exists():
                backup.rename(folder)
            raise
    return folder / SUMS


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for command in ("build", "verify"):
        commands.add_parser(command).add_argument("--output", type=Path, required=True)
    commands.add_parser("checksums", help="Print candidate SHA256SUMS for source review")
    args = parser.parse_args()
    if args.command == "checksums":
        print(encode(checksums(assets())).decode(), end="")
    elif args.command == "build":
        print(build(args.output))
    else:
        print(f"Verified {len(verify(args.output))} Cordis resources")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, ValueError, tarfile.TarError) as error:
        raise SystemExit(f"Cannot prepare Cordis runtime: {error}") from error

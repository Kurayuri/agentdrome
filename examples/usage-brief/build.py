#!/usr/bin/env python3
"""Assemble the three directory packages offline from a fixed set of inputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MIB = 1024 * 1024


def read(path, limit=MIB, *, cargo=False):
    # Cargo hard-links the final executable to its private deps cache. We copy
    # only the bytes and never publish either of these filesystem entries.
    info = path.lstat()
    if path.resolve(strict=True) != path or not stat.S_ISREG(info.st_mode) \
            or (not cargo and info.st_nlink != 1) or not 0 < info.st_size <= limit:
        raise ValueError(f"Unexpected build input: {path.name}")
    return path.read_bytes()


def unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("Duplicate manifest field")
    return obj


def host_version():
    # The framework also supports Python 3.10, which predates tomllib.
    text = read(ROOT / "Cargo.toml").decode()
    package = text.partition("[workspace.package]")[2].split("\n[", 1)[0]
    values = re.findall(r'^version\s*=\s*"(\d+\.\d+\.\d+)"\s*$', package, re.M)
    if len(values) != 1:
        raise ValueError("Expected a numeric workspace package version")
    return values[0]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def project_copy(source, destination):
    # Cargo hashes absolute paths of dependencies outside the workspace, even
    # with rustc path remapping. Stage the locked SDK inside the example's own
    # workspace so a checkout in a different directory produces the same ELF.
    def copy(path, relative):
        target = destination / relative
        target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        target.write_bytes(read(path))

    for item in ("Cargo.lock", "src/main.rs", "manifest.json"):
        copy(source / item, item)
    for crate in ("contracts", "plugin-sdk"):
        folder = ROOT / "crates" / crate
        for path in [folder / "Cargo.toml", *(folder / "src").rglob("*.rs")]:
            copy(path, path.relative_to(ROOT))

    example = read(source / "Cargo.toml").decode()
    workspace = read(ROOT / "Cargo.toml").decode()
    metadata = workspace.partition("[workspace.package]")[2].split("[profile.", 1)[0]
    if example.count('"../../crates/plugin-sdk"') != 1 or "[workspace.dependencies]" not in metadata:
        raise ValueError("Unexpected SDK workspace layout")
    example = example.replace('"../../crates/plugin-sdk"', '"crates/plugin-sdk"')
    (destination / "Cargo.toml").write_text(example + "\n[workspace.package]" + metadata, encoding="utf8")


def native(source, name, cache):
    project = cache.parent / source.name
    project_copy(source, project)
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    flags = [
        f"--remap-path-prefix={cache.parent}=/build",
        f"--remap-path-prefix={(ROOT / cargo_home).resolve()}=/cargo",
    ]
    env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags))
    subprocess.run(["cargo", "build", "--locked", "--offline", "--release",
                    "--manifest-path", project / "Cargo.toml", "--target-dir", cache],
                   cwd=ROOT, env=env, check=True)
    data = read(cache / "release" / name, 8 * MIB, cargo=True)
    if not data.startswith(b"\x7fELF"):
        raise ValueError("Build the native examples on Linux for the target architecture")
    manifest = read(project / "manifest.json")
    return ({"runtime": "process_v1", "entry": f"bin/{name}",
             "manifest": json.loads(manifest, object_pairs_hook=unique)}, data)


def script(source):
    compiled = source / "plugin"
    manifest = read(compiled / "manifest.json")
    data = read(compiled / "plugin.mjs", 8 * MIB)
    hashes = f"{digest(manifest)}  manifest.json\n{digest(data)}  plugin.mjs\n"
    info = json.loads(manifest, object_pairs_hook=unique)
    if read(compiled / "SHA256SUMS") != hashes.encode() or \
            info != json.loads(read(source / "manifest.json"), object_pairs_hook=unique):
        raise ValueError("Rebuild and verify the Cordis entry with the SDK")
    return ({"runtime": "cordis", "entry": "script/plugin.mjs", "manifest": info}, data)


def link(component, capability, title, *, page=None, queries=()):
    entry = {"plugin": component[0]["manifest"]["id"], "capability": capability, "title": title}
    if page:
        entry.update(page=page, queries=queries or [capability])
    return entry


def package(root, name, components, navigation):
    content = {component["entry"]: data for component, data in components}
    for entry in navigation:
        if page := entry.get("page"):
            if page not in {"ui/brief.html", "ui/minimal.html", "ui/quota.html"}:
                raise ValueError("Unknown example page")
            content[page] = read(HERE / page, 64 * 1024)
    manifest = {
        "format": 1, "id": name, "version": "1.0.0", "minimum_host": host_version(),
        "components": [component for component, _ in components], "navigation": navigation,
        "resources": [{"path": path, "sha256": digest(data)} for path, data in sorted(content.items())],
    }
    content["manifest.json"] = (json.dumps(manifest, indent=2, ensure_ascii=False) + "\n").encode()
    folder = root / name
    folder.mkdir(mode=0o700)
    for path, data in content.items():
        target = folder / path
        target.parent.mkdir(mode=0o700, exist_ok=True)
        with target.open("xb") as file:
            os.fchmod(file.fileno(), 0o700 if path.startswith("bin/") else 0o600)
            file.write(data)


def build(output, kind, pages=False):
    parent = output.parent
    if not output.is_absolute() or ".." in output.parts or parent.resolve(strict=True) != parent \
            or not parent.is_dir() or os.path.lexists(output):
        raise ValueError("Use a new absolute output path below an existing directory without links")
    with tempfile.TemporaryDirectory(prefix=".build-", dir=parent) as work:
        stage = Path(work) / "packages"
        stage.mkdir(mode=0o700)
        cache = Path(work) / "cargo"
        if kind in ("all", "rust"):
            quota = native(HERE.parent / "rust-quota", "example-offline-quota", cache)
            package(stage, "rust-quota", [quota], [
                link(quota, "quota.check", "离线额度试算", page="ui/quota.html" if pages else None),
            ])
        if kind in ("all", "ts"):
            minimal = script(HERE.parent / "cordis-minimal")
            package(stage, "cordis-minimal", [minimal], [
                link(minimal, "brief.show", "已保存请求数", page="ui/minimal.html" if pages else None),
                link(minimal, "brief.help", "数据来源"),
            ])
        if kind in ("all", "mixed"):
            consumer = native(HERE, "usage-brief-rust", cache)
            brief = script(HERE / "script")
            package(stage, "usage-brief", [consumer, brief], [
                link(consumer, "brief.report", "阅读用量简报"),
                link(brief, "brief.show", "用量简报", page="ui/brief.html",
                     queries=["brief.show", "brief.help"]),
                link(brief, "brief.help", "简报帮助"),
            ])

        # Reserve a fresh directory only after every requested build succeeded.
        output.mkdir(mode=0o700)
        for folder in sorted(stage.iterdir()):
            folder.rename(output / folder.name)
            print(output / folder.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--kind", choices=("all", "rust", "ts", "mixed"), default="all")
    parser.add_argument("--pages", action="store_true", help="Also attach pages to the Rust-only and TS-only examples")
    args = parser.parse_args()
    try:
        build(args.output, args.kind, args.pages)
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))

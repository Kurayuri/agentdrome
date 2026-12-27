"""W01. Cross-check the operation matrix against a frozen R01 release.

Reads only R01 inventory files, CLI help, a fresh local capability snapshot and
the pinned host sources. The optional browser pass uses four different homes.
"""
import argparse
import collections
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
DOC = ROOT / "docs/v0.3/operations.md"
BROWSER = ROOT / "apps/web/test/v03/baseline.mjs"
REVISION = "4858d152741377ecb0a2848079aef5c6b915d66b"
TASKS = {f"W{i:02d}" for i in range(2, 16)}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_set(label, actual, expected):
    if actual != expected:
        raise ValueError(f"{label}: missing {sorted(expected - actual)}, extra {sorted(actual - expected)}")


def load_matrix():
    flows, commands, scopes, hints = {}, {}, {}, set()
    for number, line in enumerate(DOC.read_text().splitlines(), 1):
        if not re.match(r"^\| [A-Z]\d\d(?: [A-Z]\d\d)* \|", line):
            continue
        fields = [cell.strip() for cell in line.strip("|").split("|")]
        require(len(fields) in (3, 4, 7) and all(fields), f"Malformed row on line {number}")
        flow, *parts = fields
        if len(fields) == 3:
            require(set(flow.split()) <= flows.keys(), f"Unknown workflow on line {number}")
            hints.update(re.findall(r"`([\w/.-]+\.tsx?)`", fields[1]))
        elif len(fields) == 7:
            require(flow not in flows, f"Duplicate workflow {flow}")
            cli, page, local, remote, evidence, tasks = parts
            flows[flow] = set(tasks.split()) & TASKS
            require(flows[flow] and all(s != "—" for s in (page, local, remote, evidence)),
                    f"Incomplete workflow {flow}")
            if cli != "—":
                names = re.findall(r"`([a-z -]+)`", cli)
                require(names, f"Missing CLI entries for {flow}")
                for name in names:
                    require(name not in commands, f"Duplicate CLI entry {name}")
                    commands[name] = cli.startswith("N ")
        else:
            access, effect, names = parts
            require(flow in flows, f"Unknown workflow {flow}")
            capabilities = re.findall(r"`([a-z0-9_.-]+)`", names)
            require(capabilities, f"No capability on line {number}")
            for name in capabilities:
                require(name not in scopes, f"Duplicate capability {name}")
                scopes[name] = (access, effect)
    check_set("Workflows", set().union(*flows.values()), TASKS)
    return len(flows), commands, scopes, hints


def leaves(run, prefix=()):
    help_text = run(*prefix, "--help")
    if "\nCommands:\n" not in help_text:
        yield " ".join(prefix)
        return
    block = help_text.split("\nCommands:\n", 1)[1].split("\n\n", 1)[0]
    for name in re.findall(r"^  ([a-z][a-z0-9-]*)\b", block, re.MULTILINE):
        if name != "help":
            yield from leaves(run, (*prefix, name))


def check_cli(binary, source, commands):
    with tempfile.TemporaryDirectory(prefix="agentdrome-w01-cli-") as home:
        env = {"HOME": home, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8",
               "AGENTDROME_HOME": home + "/state"}

        def run(*args):
            return subprocess.check_output([binary, *args], env=env, cwd=home, timeout=20, text=True)

        require(run("--version").strip() == "agentdrome 0.2.1", "Expected a 0.2.1 host")
        cli = (source / "apps/agentdrome/src/cli.rs").read_text()
        hidden = re.findall(r"#\[command\(hide = true\)\]\s+(\w+)", cli)
        require(hidden == ["Credential"] and "agentdrome credential" in run("credential", "--help"),
                "Check hidden commands")
        check_set("CLI", set(commands), set(leaves(run)) | {"credential"})
        # This is the immutable v0.2.1 Command::targetable pattern. Do not
        # attempt to discover remote support by running mutating commands.
        targetable = cli.split("fn targetable(", 1)[1].split("\n    }", 1)[0]
        variants = set(re.findall(r"Self::(\w+)", targetable))
        require("command: PluginCommand::List" in targetable, "Check targetable plugin commands")
        variants.remove("Plugin")
        forwarded = {"plugin list"} | {
            name for name in commands if name.split()[0].capitalize() in variants
        }
        check_set("CLI --node", {name for name, remote in commands.items() if remote}, forwarded)
        snapshot = json.loads(run("--json", "capabilities"))
        require(all(p["status"] == "ready" and p["builtin"] for p in snapshot["plugins"]),
                "Baseline default plugins must be ready")
        return {plugin["manifest"]["id"] for plugin in snapshot["plugins"]}


def check_access(source, scopes):
    app = source / "apps/agentdrome/src"
    host = (app / "host.rs").read_text()
    http = (app / "http.rs").read_text()
    core = (source / "crates/core/src/lib.rs").read_text()
    library = (app / "library.rs").read_text()
    # Check both ends of the peer whitelist and the separate CLI-only gate.
    outgoing = host.split("if !self.local(&target) {", 1)[1].split("return Err(forbidden())", 1)[0]
    forwarded = set(re.findall(r'"([a-z]+)"', outgoing))
    check_set("Hub forwarding", forwarded, {"snapshot", "audit", "invoke", "confirm"})
    control = host.split("async fn control(", 1)[1].split("fn present(", 1)[0]
    check_set("Node control", set(re.findall(r'^\s*"([a-z]+)" =>', control, re.M)), forwarded)
    incoming = host.split("let cap = match req.method.as_str()", 1)[1].split("_ =>", 1)[0]
    methods = {s for line in incoming.splitlines() if "=>" in line
               for s in re.findall(r'"([a-z0-9.]+)"', line.split("=>")[0])}
    check_set("Hub receiver", methods, {"ingest.supported", "ingest", "ingest.v2", "offers", "forward"})
    cli = host.split("if cli {", 1)[1].split("self.control(", 1)[0]
    check_set("Local CLI", set(re.findall(r'"([a-z-]+)" =>', cli)),
              {"catalog", "inspect", "install", "credential", "session-resume", "launch", "probes", "replace"})
    check_set("HTTP", set(re.findall(r'\.route\("/api/v1/([^"]+)"', http)),
              {"snapshot", "audit", "fleet", "plugins/doctor", "invoke", "confirm", "local", "library"})
    reserved = core.split("if from == Origin::Remote", 1)[1].split("&& from != Origin::Cli", 1)[0]
    check_set("CLI-only plugin operations", set(re.findall(r'"(plugin\.[a-z]+)"', reserved)),
              {"plugin.authorize", "plugin.suite", "plugin.upgrade", "plugin.rollback"})
    for prefix, symbol in [("session_migration.", "MIGRATION"), ("sessions.", "OPERATIONS")]:
        section = library.split(f"const {symbol}:", 1)[1].split("];", 1)[0]
        check_set(symbol, set(re.findall(r'"([a-z_.]+)"', section)), {k for k in scopes if k.startswith(prefix)})
    return sorted(forwarded)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inspect(directory):
    rows, commands, scopes, hints = load_matrix()
    inventory = json.loads((directory / "inventory.json").read_text())
    require(inventory["revision"] == REVISION, "Expected the frozen W01 release")
    manifests = directory / "manifests.json"
    require(inventory["manifests_sha256"] == sha256(manifests), "Manifest inventory changed")
    plugins = json.loads(manifests.read_text())
    release = directory / inventory["archive"].removesuffix(".tar.gz")
    binary = release / "agentdrome"
    require(inventory["programs"]["agentdrome"]["sha256"] == sha256(binary), "Baseline binary changed")
    require(inventory["sha256sums_sha256"] == sha256(release / "SHA256SUMS"), "Release inventory changed")
    subprocess.run(["sha256sum", "--check", "--quiet", "SHA256SUMS"], check=True, cwd=release)
    source = directory / "src"
    defaults = check_cli(binary, source, commands)
    forwarded = check_access(source, scopes)
    web = source / "apps/web/src"
    found = {path.relative_to(web).as_posix() for path in web.rglob("*")
             if path.suffix in (".ts", ".tsx") and re.search(r'agentdrome[\s"]|终端|命令行', path.read_text())}
    check_set("Web terminal references", hints, found)
    definitions = [c for p in plugins.values() for c in p["capabilities"]]
    check_set("Capabilities", set(scopes), {c["id"] for c in definitions})
    for cap in definitions:
        # Visibility::default() is Public in the v1 contract.
        require(scopes[cap["id"]] == (cap.get("visibility", "public"), cap["effect"]),
                f"Wrong access/effect for {cap['id']}")
    examples = {item["plugin"] for name, item in inventory["programs"].items() if name.startswith("examples/")}
    require(defaults <= (set(plugins) - examples), "Default plugin list changed")
    return {
        "revision": REVISION, "target": inventory["target"], "binary_sha256": sha256(binary),
        "manifests_sha256": sha256(manifests), "workflows": rows, "web_hint_files": len(hints),
        "cli": {"visible": len(commands) - 1, "hidden": ["credential"],
                "targetable": sorted(name for name, remote in commands.items() if remote)},
        "forwarded": forwarded, "plugins": {"default": len(defaults), "examples": len(examples),
                                            "optional": len(set(plugins) - examples - defaults)},
        "definitions": len(definitions), "unique_capabilities": len(scopes),
        "visibility": dict(collections.Counter(access for access, _ in scopes.values())),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, default=ROOT / "target/v03-baseline")
    parser.add_argument("--browser", action="store_true", help="reproduce UI gaps in real Chromium")
    args = parser.parse_args()
    directory = args.baseline.resolve()
    result = inspect(directory)
    if args.browser:
        result["browser"] = json.loads(subprocess.check_output(
            ["node", BROWSER, directory], cwd=ROOT, text=True))
        check_set("Browser observations", set(result["browser"]["observations"]), TASKS)
    print(json.dumps(result, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()

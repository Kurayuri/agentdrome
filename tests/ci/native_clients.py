"""Use Cargo's portable test binaries as disposable native CLI fixtures."""
from dataclasses import dataclass
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
PLUGINS = {"codex": "codex", "antigravity": "agy"}


def executables():
    # The native workflow has already run these tests with this target and
    # profile. Ask Cargo for exact paths rather than globbing old binaries.
    version = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, encoding="utf-8")
    target, = (line.split()[1] for line in version.splitlines() if line.startswith("host:"))
    command = ["cargo", "test", "--locked", "--offline", "--target", target,
               "-p", "agentdrome-codex", "-p", "agentdrome-antigravity", "--test", "portable",
               "--no-run", "--message-format=json-render-diagnostics"]
    result = subprocess.check_output(command, cwd=ROOT, encoding="utf-8")
    expected = {ROOT / "plugins" / plugin / "tests/portable.rs": app for plugin, app in PLUGINS.items()}
    programs = {}
    for message in map(json.loads, result.splitlines()):
        if message["reason"] != "compiler-artifact" or not message.get("executable"):
            continue
        test = message["target"]
        if test["kind"] != ["test"] or test["name"] != "portable":
            continue
        app = expected.get(Path(test["src_path"]).resolve())
        path = Path(message["executable"])
        if not app or app in programs or not path.is_absolute() or path.is_symlink() or not path.is_file():
            raise RuntimeError("Unexpected portable client test artifact")
        programs[app] = path
    if set(programs) != set(PLUGINS.values()):
        raise RuntimeError("Both portable test clients are required")
    return programs


@dataclass(frozen=True)
class Client:
    app: str
    folder: Path

    @property
    def quota_flag(self):
        return f"AGENTDROME_{self.app.upper()}_QUOTA"

    @property
    def quota_commands(self):
        if self.app == "codex":
            return ["--help", "app-server --help", "app-server --listen stdio://"]
        return ["--help", "usage --help", "usage --json"]

    @property
    def percent(self):
        return 37.5 if self.app == "codex" else 75.0

    def calls(self):
        trace = self.folder / "trace"
        return trace.read_text(encoding="utf-8").splitlines() if trace.exists() else []


def install_clients(host):
    # The fixtures verify HOME/profile and reject inherited real credentials.
    # Their command traces live next to the temporary copy, outside the archive.
    profile = host.root / "profile"
    profile.mkdir(mode=0o700)
    host.env.update(CODEX_HOME=str(profile), GEMINI_CLI_HOME=str(profile))
    binaries = executables()
    clients = []
    for app in PLUGINS.values():
        folder = host.root / ("test client " + app)
        folder.mkdir(mode=0o700)
        binary = folder / (app + (".exe" if sys.platform == "win32" else ""))
        shutil.copyfile(binaries[app], binary)
        binary.chmod(0o700)
        host.env[f"AGENTDROME_{app.upper()}_BIN"] = str(binary)
        host.env[f"AGENTDROME_{app.upper()}_HOME"] = str(profile)
        clients.append(Client(app, folder))
    return clients

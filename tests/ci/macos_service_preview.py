"""Check the extracted LaunchAgent installer without entering the user's GUI domain."""
from contextlib import ExitStack
from hashlib import sha256
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
from unittest.mock import patch


def _digest(value):
    return sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode("ascii")).hexdigest()


def check_macos_service(test, executable: Path, node):
    account, home = node.root, node.home
    test.assertIsNone(node.process)
    test.assertIn(Path(tempfile.gettempdir()).resolve(), account.parents)
    test.assertEqual(account, Path(node.env["HOME"]).resolve(strict=True))
    test.assertEqual(home, account / "state")
    test.assertEqual(home.resolve(strict=True), home)
    test.assertTrue((home / "host.lock").is_file() and (home / "host.sqlite3").is_file())
    release = executable.parent
    test.assertEqual(executable.name, "agentdrome")
    test.assertFalse(account.is_relative_to(release))
    script = release / "scripts/macos-service"
    source = Path(__file__).resolve().parents[2] / "scripts/macos-service"
    test.assertEqual(script.resolve(strict=True), script)
    test.assertTrue(os.access(script, os.X_OK))
    test.assertEqual(sha256(script.read_bytes()).digest(), sha256(source.read_bytes()).digest())
    api = runpy.run_path(str(script))
    pin = sha256((release / "SHA256SUMS").read_bytes()).hexdigest()
    binaries = api["verify_release"]({"path": str(release), "sha256": pin})
    test.assertTrue({"agentdrome", "agentdrome-codex", "agentdrome-antigravity"} <= binaries)

    # The release and initialized state must be separate directories inside
    # one user home. Keep archive modes and copy the verified bytes, never
    # hard-link executables or use the runner's own Library/LaunchAgents.
    with ExitStack() as setup:
        directory = setup.enter_context(tempfile.TemporaryDirectory(dir=account, prefix="App builds "))
        installed = shutil.copytree(release, Path(directory) / release.name, symlinks=True)
        library = account / "Library"
        if not os.path.lexists(library):
            library.mkdir(mode=0o700)
            setup.callback(library.rmdir)
        test.assertEqual(library.resolve(strict=True), library)
        agents = library / "LaunchAgents"
        test.assertFalse(os.path.lexists(agents))
        manager = api["Launchd"](os.getuid(), account)
        service = api["Service"](account, home, manager)
        label = "org.agentdrome.node." + sha256(os.fsencode(home)).hexdigest()[:20]
        plist = agents / (label + ".plist")
        test.assertEqual(service.path, plist)
        before = _digest(api["tree"](home))

        # Headless runners need no logged-in user. Inject only launchctl's
        # read-only "not loaded" reply and forbid all real child processes.
        absent = subprocess.CompletedProcess([], 113, b"", f'Could not find service "{label}"'.encode())
        args = ["install", "--home", str(home), "--release", str(installed), "--sha256"]
        with (
            patch.object(manager, "call", return_value=absent) as query,
            patch("subprocess.Popen", side_effect=AssertionError("preview launched a process")) as spawn,
        ):
            report = service.run(api["options"]([*args, pin]))
            query.assert_called_once_with("print", f"gui/{os.getuid()}/{label}")
            query.reset_mock()
            wrong = ("1" if pin[0] == "0" else "0") + pin[1:]
            with test.assertRaisesRegex(api["Refused"], "manifest does not match"):
                service.run(api["options"]([*args, wrong]))
            query.assert_called_once_with("print", f"gui/{os.getuid()}/{label}")
            spawn.assert_not_called()

        expected = dict(action="install", state="unloaded", label=label, plist=str(plist),
                        home=str(home), installed=False, settings=None,
                        next=dict(port=7840, peer_listen=None, enabled=False, previous=None,
                                  current=dict(path=str(installed), sha256=pin)))
        test.assertEqual(report, dict(expected, status="preview", plan_sha256=_digest(expected)))
        test.assertFalse(os.path.lexists(agents))
        test.assertEqual(_digest(api["tree"](home)), before)

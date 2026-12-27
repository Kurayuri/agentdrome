"""Disposable LaunchAgent fixtures. Never invoke a real user service or node."""
from contextlib import redirect_stderr
import fcntl
import hashlib
import io
import os
from pathlib import Path
import plistlib
import runpy
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[3] / "scripts/macos-service"
API = runpy.run_path(str(SCRIPT))
Refused, Launchd = API["Refused"], API["Launchd"]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def release(account, name):
    root = account / name
    root.mkdir(mode=0o700)
    (root / "web").mkdir(mode=0o700)
    files = {"agentdrome": name.encode(), "web/index.html": b"UI", "agentdrome-accounts": b"plugin"}
    for path, content in files.items():
        (root / path).write_bytes(content)
        (root / path).chmod(0o700 if "/" not in path else 0o600)
    return root, index(root)


def index(root):
    path = root / "SHA256SUMS"
    data = "".join(f"{sha(item.read_bytes())}  {item.relative_to(root)}\n"
                   for item in sorted(root.rglob("*")) if item.is_file() and item != path)
    path.write_bytes(data.encode())
    path.chmod(0o600)
    return sha(path.read_bytes())


class Manager(Launchd):
    def __init__(self, account):
        super().__init__(os.geteuid(), account)
        self.loaded = None
        self.running = False
        self.actions = []
        self.versions = {}
        self.checks = []
        self.failure = None
        self.program = None
        self.arguments = []
        self.publish = True

    def call(self, verb, target, *args):
        if verb != "print":
            self.actions.append([verb, target, *args])
            if self.failure == verb:
                return subprocess.CompletedProcess([], 42, b"private-manager-output", b"secret")
        if verb == "bootstrap":
            self.loaded = Path(args[0])
            data = plistlib.loads(self.loaded.read_bytes())
            self.program = data["Program"]
            self.arguments = data["ProgramArguments"]
            self.running = data["RunAtLoad"]
        elif verb == "bootout":
            (Path(self.arguments[2]) / "endpoint.json").unlink(missing_ok=True)
            self.loaded = None
            self.running = False
        elif verb == "kickstart":
            self.running = True
        elif verb == "print":
            if self.loaded is None:
                label = target.split("/")[-1]
                return subprocess.CompletedProcess([], 113, b"",
                    f'Could not find service "{label}" in domain for user gui'.encode())
            arguments = "".join("\t\t" + arg + "\n" for arg in self.arguments)
            description = (f"\tpath = {self.loaded}\n\tprogram = {self.program}\n"
                           "\targuments = {\n" + arguments + "\t}\n"
                           f"\tstate = {'running' if self.running else 'waiting'}\n"
                           "\tenvironment = {\n\t\tprivate = sensitive\n\t}\n"
                           "\tresource coalition = {\n\t\tstate = active\n\t}\n")
            return subprocess.CompletedProcess([], 0, description.encode(), b"")
        else:
            raise AssertionError(verb)
        if self.running and self.publish:
            endpoint = Path(self.arguments[2]) / "endpoint.json"
            endpoint.write_text("synthetic endpoint")
            endpoint.chmod(0o600)
        return subprocess.CompletedProcess([], 0, b"", b"")

    def version(self, root, home):
        self.checks.append(root)
        return self.versions.get(root, (0, 2, 0))


class TestLaunchAgent(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.account = Path(temp.name)
        (self.account / "Library").mkdir(mode=0o700)
        self.home = self.account / '节点 α & <test> $()'
        self.home.mkdir(mode=0o700)
        for name in ("host.lock", "host.sqlite3"):
            (self.home / name).write_bytes(b"synthetic")
            (self.home / name).chmod(0o600)
        self.first, self.pin = release(self.account, 'Build A & <1>')
        self.second, self.next = release(self.account, "Build B")
        self.manager = Manager(self.account)
        self.service = API["Service"](self.account, self.home, self.manager)
        self.path = self.service.path
        self.install = ["install", "--release", str(self.first), "--sha256", self.pin]
        self.switch = ["switch", "--release", str(self.second), "--sha256", self.next]
        self.rollback = ["rollback", "--sha256", self.pin]

    def invoke(self, *args):
        return self.service.run(API["options"]([*args, "--home", str(self.home)]))

    def apply(self, *args):
        preview = self.invoke(*args)
        self.assertEqual(preview["status"], "preview")
        return self.invoke(*args, "--apply", "--expect", preview["plan_sha256"])

    def test_preview_does_not_create_files_or_run_candidate_and_arguments_stay_literal(self):
        preview = self.invoke(*self.install, "--port", "8123")
        self.assertFalse(self.path.parent.exists())
        self.assertEqual(self.manager.actions, [])
        self.assertEqual(self.manager.checks, [])
        self.assertFalse(self.invoke("status")["installed"])
        with self.assertRaisesRegex(Refused, "confirmation"):
            self.invoke(*self.install, "--port", "8124", "--expect", preview["plan_sha256"], "--apply")
        self.assertFalse(self.path.parent.exists())
        self.apply(*self.install, "--port", "8123")
        self.assertEqual(self.path.stat().st_mode & 0o777, 0o600)
        job = plistlib.loads(self.path.read_bytes())
        self.assertEqual(job["ProgramArguments"], [str(self.first / "agentdrome"), "--home",
                         str(self.home), "serve", "--port", "8123", "--web-dir", str(self.first / "web")])
        self.assertEqual(job["Umask"], 0o077)
        self.assertFalse(job["RunAtLoad"])
        self.assertFalse(self.manager.actions)
        with self.assertRaises(Refused):
            self.apply(*self.install)

    def test_explicit_lifecycle_targets_only_this_gui_job_and_preserves_data(self):
        self.apply(*self.install)
        self.assertEqual(self.apply("start")["state"], "running")
        self.assertEqual(self.manager.actions, [
            ["bootstrap", self.manager.domain, str(self.path)], ["kickstart", self.service.target]])
        with self.assertRaises(Refused):
            self.apply("start")
        self.apply("enable")
        self.assertTrue(plistlib.loads(self.path.read_bytes())["RunAtLoad"])
        self.assertEqual(self.apply("restart")["state"], "running")
        self.assertEqual(self.manager.actions[-2:], [
            ["bootout", self.service.target], ["bootstrap", self.manager.domain, str(self.path)]])
        self.assertNotIn("sensitive", str(self.invoke("status")))
        with self.assertRaises(Refused):
            self.apply(*self.switch)
        self.assertEqual(self.apply("stop")["state"], "unloaded")
        with self.assertRaises(Refused):
            self.apply("uninstall")
        self.apply("disable")
        self.assertFalse(self.apply("uninstall")["installed"])
        self.assertFalse(self.path.exists())
        self.assertEqual((self.home / "host.sqlite3").read_bytes(), b"synthetic")

    def test_idle_and_active_foreign_jobs_are_never_stopped_or_overwritten(self):
        self.apply(*self.install)
        self.apply("start")
        self.manager.program = "/foreign/node"
        actions = self.manager.actions.copy()
        for action in ("stop", "restart", "disable", "uninstall"):
            with self.assertRaisesRegex(Refused, "another installation"):
                self.invoke(action)
        self.assertEqual(self.manager.actions, actions)
        self.manager.program = str(self.first / "agentdrome")
        original = self.path.read_bytes()
        self.path.write_bytes(original.replace(b"7840", b"9999"))
        with self.assertRaises(Refused):
            self.invoke("disable")
        self.path.write_bytes(original)
        self.path.chmod(0o644)
        with self.assertRaises(Refused):
            self.invoke("status")

    def test_moved_or_modified_release_cannot_be_started_but_can_be_removed(self):
        self.apply(*self.install)
        plan = self.invoke("start")
        (self.first / "web/index.html").write_text("drift")
        with self.assertRaises(Refused):
            self.invoke("start", "--expect", plan["plan_sha256"], "--apply")
        self.assertFalse(self.manager.actions)
        shutil.rmtree(self.first)
        self.apply("uninstall")
        self.assertFalse(self.path.exists())

    def test_edited_arguments_cannot_target_a_different_user_job(self):
        self.apply(*self.install)
        self.apply("start")
        self.manager.arguments[2] = "/foreign/home"
        actions = self.manager.actions.copy()
        with self.assertRaisesRegex(Refused, "different arguments"):
            self.invoke("stop")
        self.assertEqual(actions, self.manager.actions)

    def test_explicit_hub_listener_roundtrips_across_switch_and_rollback(self):
        for address in ["localhost:7888", "::1:8888", "1.2.3.4:0", "[fe80::1%en0]:7841", "bad"]:
            with self.assertRaises(Refused):
                self.invoke(*self.install, "--peer-listen", address)
        self.apply(*self.install, "--peer-listen", "[::1]:7841")
        self.apply(*self.switch)
        self.apply(*self.rollback)
        argv = plistlib.loads(self.path.read_bytes())["ProgramArguments"]
        self.assertEqual(argv[-2:], ["--peer-listen", "[::1]:7841"])

    def test_no_success_without_a_fresh_endpoint_and_no_second_host(self):
        self.apply(*self.install)
        with (self.home / "host.lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with self.assertRaises(BlockingIOError):
                self.apply("start")
        self.assertFalse(self.manager.actions)
        self.manager.publish = False
        stale = self.home / "endpoint.json"
        stale.write_bytes(b"unread private data")
        stale.chmod(0o600)
        with patch("time.monotonic", side_effect=[0, 60]):
            with self.assertRaisesRegex(Refused, "did not reach"):
                self.apply("start")

    def test_release_and_data_are_rechecked_after_the_read_only_probe(self):
        self.apply(*self.install)
        old = self.path.read_bytes()
        with self.assertRaisesRegex(Refused, "separate directory"):
            self.invoke("switch", "--release", str(self.first) + "/", "--sha256", self.pin)
        def version(root, home):
            (home / "host.sqlite3").write_bytes(b"concurrent activity")
            return (0, 2, 0)
        with patch.object(self.manager, "version", side_effect=version):
            with self.assertRaisesRegex(Refused, "during the release check"):
                self.apply(*self.switch)
        self.assertEqual(self.path.read_bytes(), old)

    def test_empty_directories_never_silently_initialize_nodes_or_reuse_another_job(self):
        (self.home / "host.sqlite3").unlink()
        with self.assertRaises(FileNotFoundError):
            self.apply(*self.install)
        self.assertFalse(self.path.exists())
        self.assertFalse((self.home / "host.sqlite3").exists())

    def test_package_and_state_links_and_insecure_directories_are_refused(self):
        with self.assertRaises(Refused):
            self.invoke(*self.install[:-1], "0" * 64)
        self.first.chmod(0o777)
        with self.assertRaises(Refused):
            self.invoke(*self.install)
        self.first.chmod(0o700)
        extra = self.first / "extra"
        extra.write_bytes(b"unlisted")
        with self.assertRaises(Refused):
            self.apply(*self.install)
        extra.unlink()
        extra.symlink_to(self.first / "agentdrome")
        with self.assertRaises((Refused, OSError)):
            self.apply(*self.install)
        extra.unlink()
        os.link(self.first / "agentdrome", self.account / "alias")
        with self.assertRaises(Refused):
            self.invoke(*self.install)
        self.assertEqual(self.manager.checks, [])
        self.assertFalse(self.path.parent.exists())

    def test_manager_errors_never_expose_output_or_authorize_changes(self):
        self.apply(*self.install)
        with patch.object(self.manager, "call", return_value=subprocess.CompletedProcess(
                [], 1, b"", b"secret")):
            with self.assertRaisesRegex(Refused, "cannot verify") as error:
                self.invoke("enable")
        self.assertNotIn("secret", str(error.exception))
        self.manager.failure = "bootstrap"
        with self.assertRaisesRegex(Refused, "bootstrap failed") as error:
            self.apply("start")
        self.assertNotIn("secret", str(error.exception))
        self.assertNotIn("private-manager-output", str(error.exception))
        self.assertFalse(self.manager.running)

    def test_switch_requires_stopped_node_and_preserves_a_single_verified_rollback(self):
        self.apply(*self.install)
        old = self.path.read_bytes()
        with (self.home / "host.lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with self.assertRaises(BlockingIOError):
                self.invoke(*self.switch)
        self.assertEqual(self.path.read_bytes(), old)
        self.apply("enable")
        with self.assertRaises(Refused):
            self.invoke(*self.switch)
        self.apply("disable")
        self.apply("start")
        with self.assertRaises(Refused):
            self.invoke(*self.switch)
        self.apply("stop")
        self.assertEqual(self.apply(*self.switch)["settings"]["current"]["sha256"], self.next)
        self.assertFalse(self.manager.running)
        with self.assertRaises(Refused):
            self.invoke("rollback", "--sha256", self.next)
        self.apply(*self.rollback)
        self.assertEqual(self.path.read_bytes(), old)
        with self.assertRaises(Refused):
            self.invoke(*self.rollback)

    def test_state_drift_blocks_stale_plan_and_prevents_unsafe_reversion(self):
        self.apply(*self.install)
        before = self.path.read_bytes()
        plan = self.invoke(*self.switch)
        state = self.home / "additional"
        state.write_bytes(b"pending")
        state.chmod(0o600)
        with self.assertRaises(Refused):
            self.invoke(*self.switch, "--apply", "--expect", plan["plan_sha256"])
        self.assertEqual(self.path.read_bytes(), before)
        self.apply(*self.switch)
        switched = self.path.read_bytes()
        state.write_bytes(b"new rows")
        with self.assertRaisesRegex(Refused, "changed"):
            self.apply(*self.rollback)
        self.assertEqual(self.path.read_bytes(), switched)
        self.assertEqual(state.read_bytes(), b"new rows")
        state.write_bytes(b"pending")
        self.apply(*self.rollback)
        self.assertEqual(self.path.read_bytes(), before)

    def test_same_version_new_build_can_switch_but_a_copy_must_not_replace_the_rollback_pin(self):
        self.apply(*self.install)
        # Both fixtures report the same version. The manifest distinguishes builds.
        self.assertNotEqual(self.pin, self.next)
        self.apply(*self.switch)
        original = self.path.read_bytes()
        duplicate = shutil.copytree(self.second, self.account / "Copy of B")
        with self.assertRaisesRegex(Refused, "distinct release"):
            self.invoke("switch", "--release", str(duplicate), "--sha256", self.next)
        self.assertEqual(self.path.read_bytes(), original)
        self.assertEqual(self.apply(*self.rollback)["settings"]["current"]["sha256"], self.pin)

    def test_same_version_prior_build_requires_rollback_even_from_a_different_directory(self):
        self.apply(*self.install)
        self.apply(*self.switch)
        original = self.path.read_bytes()
        previous_copy = shutil.copytree(self.first, self.account / "Copy of A")
        state = self.home / "host.sqlite3"
        cold = state.read_bytes()
        for data in (cold, b"new format"):
            state.write_bytes(data)
            for release_dir in (self.first, previous_copy):
                with self.subTest(changed=data != cold, release=release_dir.name):
                    with self.assertRaisesRegex(Refused, "use rollback"):
                        self.invoke("switch", "--release", str(release_dir), "--sha256", self.pin)
        with self.assertRaisesRegex(Refused, "node data changed"):
            self.invoke(*self.rollback)
        self.assertEqual(self.path.read_bytes(), original)
        self.assertEqual(state.read_bytes(), b"new format")
        state.write_bytes(cold)
        self.assertEqual(self.apply(*self.rollback)["settings"]["current"]["path"], str(self.first))

    def test_downgrades_and_removed_plugins_never_replace_the_managed_job(self):
        self.apply(*self.install)
        self.manager.versions[self.second] = (0, 1, 1)
        before = self.path.read_bytes()
        with self.assertRaisesRegex(Refused, "downgrade"):
            self.apply(*self.switch)
        (self.second / "agentdrome-accounts").unlink()
        with self.assertRaisesRegex(Refused, "missing installed"):
            self.invoke(*self.switch[:-1], index(self.second))
        self.assertEqual(self.path.read_bytes(), before)

    def test_apply_and_confirmation_are_inseparable(self):
        with redirect_stderr(io.StringIO()):
            for args in (["--apply"], ["--expect", self.pin], ["--app", "--expect", self.pin]):
                with self.assertRaises(SystemExit):
                    self.invoke(*self.install, *args)

    def test_platform_probe_is_read_only_and_rejects_diagnostics_build(self):
        manager = Launchd(os.geteuid(), self.account)
        with patch("subprocess.run", return_value=subprocess.CompletedProcess(
                [], 0, b'{"platform":"macos","host":"unsupported_platform"}', b"")) as execute:
            with self.assertRaisesRegex(Refused, "cannot serve"):
                manager.version(self.first, self.home)
            argv = execute.call_args.args[0]
            self.assertEqual(argv, [self.first / "agentdrome", "--home", self.home, "--json", "platform"])
            self.assertNotIn("shell", execute.call_args.kwargs)


if __name__ == "__main__":
    unittest.main()

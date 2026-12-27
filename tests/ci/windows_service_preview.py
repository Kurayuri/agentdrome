"""Read-only Windows service preflight against an extracted node distribution."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess


def _snapshot(root):
    files = {}
    for path in root.rglob("*"):
        name = path.relative_to(root).as_posix()
        if path.is_dir():
            files[name] = None
        else:
            digest = hashlib.sha256()
            with path.open("rb") as stream:
                for block in iter(lambda: stream.read(1024 * 1024), b""):
                    digest.update(block)
            files[name] = digest.hexdigest()
    return files


def check_windows_service(test, executable: Path, node):
    test.assertIsNone(node.process)
    test.assertEqual(executable.name, "agentdrome.exe")
    state = _snapshot(node.home)
    for name in ("host.lock", "host.sqlite3"):
        test.assertIsNotNone(state.get(name))
    test.assertNotIn("endpoint.json", state)

    # The runner checkout may inherit shared write permissions. Use the same
    # private test profile as the initialized node and inherit its parent ACL.
    package = _snapshot(executable.parent)
    release = node.root / "verified release"
    shutil.copytree(executable.parent, release, copy_function=shutil.copyfile)
    test.assertEqual(_snapshot(release), package)
    manifest = package["SHA256SUMS"]
    script = release / "scripts/windows-service.ps1"

    # Keep the synthetic profile, expose only the system modules plus pwsh's
    # built-ins, and leave script execution policy and scheduler errors intact.
    pwsh = shutil.which("pwsh.exe")
    test.assertIsNotNone(pwsh, "The Windows service test requires PowerShell 7")
    env = node.env.copy()
    for name in ("SystemDrive", "windir", "ProgramFiles", "ProgramFiles(x86)",
                 "ProgramW6432", "ComSpec", "PATHEXT"):
        if name in os.environ:
            env[name] = os.environ[name]
    modules = Path(env["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/Modules"
    env.update(PSModulePath=os.pathsep.join((str(Path(pwsh).parent / "Modules"), str(modules))),
               POWERSHELL_TELEMETRY_OPTOUT="1", POWERSHELL_UPDATECHECK="Off")

    def query(*args):
        result = subprocess.run([pwsh, "-NoProfile", "-NonInteractive", "-File", script,
                                 "-DataDirectory", node.home, *args],
                                env=env, cwd=node.root, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=90)
        test.assertEqual(result.returncode, 0, result.stderr[:1000])
        return json.loads(result.stdout)

    before = query("-Action", "Status")
    test.assertEqual(before["State"], "Absent")
    test.assertIsNone(before["Installation"])
    test.assertRegex(before["Task"], r"^Agentdrome-[a-f0-9]{24}$")
    preview = query("-Action", "Install", "-Release", release, "-ManifestSha256", manifest)
    test.assertEqual(preview["Status"], "preview")
    test.assertRegex(preview["PlanSha256"], r"^[a-f0-9]{64}$")
    plan = preview["Plan"]
    test.assertEqual((plan["Action"], plan["Task"], plan["State"]), ("Install", before["Task"], "Absent"))
    test.assertIsNone(plan["Current"])
    title = (release / "README.zh-CN.md").read_text(encoding="utf-8").splitlines()[0]
    test.assertEqual(plan["TargetVersion"], title.split()[2])
    target = plan["Target"]
    test.assertEqual(target["Name"], before["Task"])
    test.assertEqual(target["Manifest"], manifest)
    test.assertEqual(target["Root"], str(release))
    test.assertEqual(target["Executable"], str(release / executable.name))
    test.assertEqual(target["Arguments"], f'--home "{node.home}" serve --port 7840')

    test.assertEqual(query("-Action", "Status"), before)
    test.assertTrue(_snapshot(node.home) == state, "Service preview changed node state")
    test.assertEqual(_snapshot(release), package)

"""Both native node formats round trip without a cross compiler or installed host."""
from hashlib import sha256
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest


API = runpy.run_path(str(Path(__file__).resolve().parents[2] / "scripts/native_package.py"))
stage = API["stage"]
publish = API["publish"]


class NodeArchive(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="native packaging ")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.bin = self.root / "built-program"
        self.bin.write_bytes(b"not executable")
        self.binaries = {"agentdrome": self.bin, "agentdrome-usage": self.bin}
        self.web = self.root / "web"
        (self.web / "assets").mkdir(parents=True)
        (self.web / "index.html").write_bytes(b"<html></html>")
        (self.web / "assets/test.js").write_bytes(b"/* example */")
        self.script = self.root / "macos-service"
        self.windows = self.root / "windows-service.ps1"
        self.notice = self.root / "NOTICE"
        (self.root / "windows").mkdir()
        self.helper = self.root / "windows/tasks.ps1"
        (self.root / "windows/files.ps1").write_bytes(b"files")
        for path in (self.script, self.windows, self.notice, self.helper):
            path.write_bytes(b"example")
        self.desktop = self.root / "desktop"
        self.desktop.mkdir()
        source = API["ROOT"] / "apps/desktop"
        self.modules = runpy.run_path(str(source / "package_desktop.py"))["FILES"]
        for name in (*self.modules, "agentdrome-desktop", "package_desktop.py", "desktop_share.py"):
            shutil.copyfile(source / name, self.desktop / name)
        (self.desktop / "desktop_local.py").write_bytes(b"not shipped")
        (self.root / "windows/local.ps1").write_bytes(b"not shipped")
        self.output = self.root / "dist"
        self.output.mkdir()

    def folder(self, name):
        directory = self.root / name
        directory.mkdir()
        return directory / "agentdrome-test"

    def build(self, folder, windows):
        target = "x86_64-pc-windows-msvc" if windows else "aarch64-apple-darwin"
        script = self.windows if windows else self.script
        return stage(folder, target, "1.0.0", self.binaries, self.web, script, self.notice, self.desktop)

    def test_recheck_node_scripts_web_and_digests(self):
        self.binaries.update({"agentdrome-routing-ordered": self.bin, "agentdrome-routing-weighted": self.bin})
        for windows in (True, False):
            with self.subTest(windows=windows):
                folder = self.folder(str(windows))
                executable = self.build(folder, windows)
                archive = self.output / (folder.name + (".zip" if windows else ".tar.gz"))
                manifest = folder / "SHA256SUMS"
                files = [row[66:] for row in manifest.read_text().splitlines()]
                self.assertEqual(files, sorted(files))
                self.assertEqual(len(files), len(self.modules) + (13 if windows else 11))
                for policy in ("ordered", "weighted"):
                    self.assertIn(f"agentdrome-routing-{policy}" + (".exe" if windows else ""), files)
                self.assertNotIn("agentdrome-builtins.json", files)
                self.assertIn("apps/desktop/agentdrome-desktop", files)
                self.assertIn("apps/desktop/desktop_api.py", files)
                self.assertIn("apps/desktop/desktop_share.py", files)
                self.assertIn("apps/desktop/desktop_win32.py", files)
                self.assertNotIn("apps/desktop/package_desktop.py", files)
                self.assertNotIn("apps/desktop/desktop_local.py", files)
                self.assertNotIn("scripts/windows/local.ps1", files)

                def verify(binary):
                    self.assertFalse(archive.exists())
                    self.assertEqual(binary.read_bytes(), b"not executable")
                    self.assertNotEqual(binary.parent, folder)
                    self.assertEqual((binary.parent / "web/assets/test.js").read_bytes(), b"/* example */")
                    self.assertIn("README.zh-CN.md", files)
                    self.check_guide(binary, windows)
                    if windows:
                        self.assertIn("agentdrome-usage.exe", files)
                        self.assertIn("scripts/windows/tasks.ps1", files)
                    else:
                        self.assertIn("agentdrome-usage", files)
                        self.assertIn("scripts/macos-service", files)
                        if sys.platform != "win32":
                            for directory in (binary.parent, binary.parent / "web" / "assets"):
                                self.assertEqual(directory.stat().st_mode & 0o077, 0)

                previous = os.umask(0o002) if os.name == "posix" else None
                try:
                    publish(folder, executable, self.output, verify)
                    if previous is not None:
                        self.assertEqual(os.umask(previous), 0o002)
                finally:
                    if previous is not None:
                        os.umask(previous)
                for source, suffix, name in ((archive, ".sha256", archive.name),
                                              (manifest, ".manifest.sha256", folder.name + "/SHA256SUMS")):
                    checksum = self.output / (archive.name + suffix)
                    self.assertEqual(checksum.read_text(), f"{sha256(source.read_bytes()).hexdigest()}  {name}\n")

    def check_guide(self, binary, windows):
        readme = (binary.parent / "README.zh-CN.md").read_text(encoding="utf-8")
        if windows:
            launcher = r"py -3 -I .\apps\desktop\agentdrome-desktop"
            home = r'"$env:LOCALAPPDATA\Agentdrome-Lab"'
            preview = rf".\scripts\windows-service.ps1 -Action Install -DataDirectory {home}"
            setup = ("codex.exe", "agy.exe", "& $env:AGENTDROME_CODEX_BIN login",
                     "& $env:AGENTDROME_AGY_BIN", "$env:CODEX_HOME = $env:AGENTDROME_CODEX_HOME",
                     "$env:GEMINI_CLI_HOME = $env:AGENTDROME_AGY_HOME")
            self.assertIn("Install、Enable、Start", readme)
            self.assertIn("-Apply -Expect", readme)
        else:
            launcher = "python3 -I ./apps/desktop/agentdrome-desktop"
            home = '"$HOME/Library/Application Support/Agentdrome-Lab"'
            preview = f"./scripts/macos-service install --home {home}"
            setup = ("export AGENTDROME_CODEX_BIN=", "export AGENTDROME_AGY_BIN=",
                     '"$AGENTDROME_CODEX_BIN" login', '"$AGENTDROME_AGY_BIN"',
                     'export CODEX_HOME="$AGENTDROME_CODEX_HOME"', 'export GEMINI_CLI_HOME="$AGENTDROME_AGY_HOME"')
            self.assertIn("--apply --expect", readme)
        for text in setup:
            self.assertIn(text, readme)
        self.assertIn(f"{binary.name} --home {home} serve", readme)
        self.assertIn(preview, readme)
        # Confirmation is described separately. No executable example can
        # install a service or authorize a query by pasting a whole block.
        commands = [line.strip() for line in readme.splitlines() if line.startswith("    ")]
        self.assertNotIn("-apply", "\n".join(commands).lower())
        self.assertNotIn("AGENTDROME_AGY_BIN login", "\n".join(commands))
        self.assertNotIn('AGENTDROME_AGY_BIN" login', "\n".join(commands))
        self.assertIn(f'{binary.name} --home {home} confirm "<operation_id>"', readme)
        for app in ("CODEX", "AGY"):
            for key in ("BIN", "HOME", "QUOTA"):
                self.assertIn(f"AGENTDROME_{app}_{key}", readme)
        for capability in ("account.verify", "quota.collect"):
            self.assertIn(f"{binary.name} --home {home} invoke {capability} --app codex", readme)
        for action in ("--once", "--tray", "--share 8765 --minutes 60"):
            self.assertIn(f"{launcher} --home {home} {action}", readme)
        helper = binary.parent / "apps/desktop/agentdrome-desktop"
        help_text = subprocess.run([sys.executable, "-I", "-B", "-X", "utf8", helper, "--help"], cwd=binary.parent,
                                   capture_output=True, timeout=10, check=True).stdout
        for option in (b"--home", b"--once", b"--tray", b"--share", b"--minutes", b"--all-nodes"):
            self.assertIn(option, help_text)

    def test_refuse_unexpected_web_or_missing_service_files(self):
        stray = self.web / ".env"
        stray.write_text("unwanted")
        with self.assertRaisesRegex(SystemExit, "Unexpected web asset"):
            self.build(self.folder("extras"), False)
        stray.unlink()
        (self.desktop / "package_desktop.py").write_bytes(b"FILES = ('../desktop_win32.py',)")
        with self.assertRaisesRegex(SystemExit, "Unexpected desktop"):
            self.build(self.folder("path"), False)
        self.helper.unlink()
        with self.assertRaisesRegex(SystemExit, r"tasks\.ps1"):
            self.build(self.folder("missing"), True)

    def test_refuse_standalone_copies_of_linked_handlers(self):
        for windows in (True, False):
            for name in ("agentdrome-kicker", "agentdrome-lmfpd", "agentdrome-routing-fixed"):
                with self.subTest(windows=windows, name=name):
                    self.binaries[name] = self.bin
                    with self.assertRaisesRegex(SystemExit, f"linked builtin: {name}"):
                        self.build(self.folder(f"{windows}-{name}"), windows)
                    del self.binaries[name]

    def test_mutations_in_the_extracted_tree_prevent_publication(self):
        folder = self.folder("mutation")
        executable = self.build(folder, False)
        with self.assertRaisesRegex(SystemExit, "manifest"):
            publish(folder, executable, self.output, lambda p: (p.parent / "temp").write_bytes(b"unexpected"))
        self.assertEqual(list(self.output.iterdir()), [])


if __name__ == "__main__":
    unittest.main()

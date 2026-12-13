"""Exercise agentctl without touching the real daemon or config."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
FEATURES = {
    "api_key_model_discovery": True,
    "auth_elicitation": True,
    "code_mode_host": True,
    "mcp_oauth_refresh_coordination": False,
    "tool_suggest": True,
}


class AlignmentTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.directory = Path(self.temp.name)
        self.script = self.directory / "agentctl"
        shutil.copy2(ROOT / self.script.name, self.script)
        shutil.copytree(ROOT / "scripts/agentctl", self.directory / "scripts/agentctl")
        self.state = self.directory / "state.json"
        self.state.write_text(json.dumps({**FEATURES, "api_key_model_discovery": False,
                                         "tool_suggest": False}))
        self.requests = self.directory / "requests.jsonl"
        self.codex = self.directory / "codex"
        self.codex.write_text("""#!/usr/bin/env python3
import json, os, sys
if sys.argv[1:3] == ['features', 'list']:
    for name, value in json.loads(os.environ['LOCAL_FEATURES']).items():
        print(name, 'under development', str(value).lower())
elif sys.argv[1:] == ['--version']:
    print('codex-cli test')
else:
    raise SystemExit('unexpected command: ' + repr(sys.argv))
""")
        self.codex.chmod(0o755)
        (self.directory / "codex-sock-cli.py").write_text("""
import json, os
from pathlib import Path
class AppServerClient:
    @classmethod
    def connect(cls, socket, timeout): return cls()
    def __enter__(self): return self
    def __exit__(self, *args): pass
    def request(self, method, params):
        state_path = Path(os.environ['STATE'])
        state = json.loads(state_path.read_text())
        if method == 'experimentalFeature/list':
            items = list(state.items())
            start = int(params.get('cursor') or 0)
            return {'data': [{'name': k, 'enabled': v} for k, v in items[start:start+2]],
                    'nextCursor': str(start+2) if start+2 < len(items) else None}
        if method == 'experimentalFeature/enablement/set':
            with open(os.environ['REQUESTS'], 'a') as out:
                out.write(json.dumps(params) + '\\n')
            behavior = os.environ.get('BEHAVIOR')
            if behavior == 'error': raise RuntimeError('simulated RPC failure')
            if behavior == 'unsupported': return {'enablement': {}}
            if behavior != 'protected':
                state.update(params['enablement'])
                state_path.write_text(json.dumps(state))
            return params
        raise AssertionError('unexpected mutating method: ' + method)
""")
        self.env = {**os.environ, "STATE": str(self.state), "REQUESTS": str(self.requests),
                    "LOCAL_FEATURES": json.dumps(FEATURES)}

    def run_check(self, *args, answers="", action="check"):
        result = subprocess.run(
            [str(self.script), "codex", "config", action, "--codex-bin", str(self.codex), "--socket", "/unused",
             "--json", *args], input=answers, text=True, capture_output=True,
            env=self.env, timeout=10, cwd=self.directory,
        )
        return result, json.loads(result.stdout) if result.stdout else None

    def writes(self):
        return [json.loads(line) for line in self.requests.read_text().splitlines()] if self.requests.exists() else []

    def test_default_is_read_only(self):
        result, report = self.run_check("--all")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(report["differences"], 2)
        self.assertEqual(self.writes(), [])

    def test_interactive_yes_and_no(self):
        result, report = self.run_check("--all", action="align", answers="invalid\ny\nn\n")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.writes(), [{"enablement": {"api_key_model_discovery": True}}])
        self.assertEqual([a["status"] for a in report["alignment"]], ["aligned", "skipped"])
        self.assertIn("Enter y", result.stderr)

    def test_yes_aligns_all_and_verifies(self):
        result, report = self.run_check("--all", "-y", action="align")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(report["differences"], 0)
        self.assertEqual(len(self.writes()), 2)
        self.assertNotIn("[y/N/q]", result.stderr)

    def test_default_scope_does_not_modify_other_features(self):
        result, _ = self.run_check("-y", action="align")
        self.assertEqual(result.returncode, 0)
        self.assertFalse(json.loads(self.state.read_text())["tool_suggest"])
        self.assertEqual(len(self.writes()), 1)

    def test_eof_quit_and_default_no_do_not_write(self):
        for answers in ("", "q\n", "\n\n"):
            with self.subTest(answers=answers):
                result, _ = self.run_check("--all", action="align", answers=answers)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(self.writes(), [])

    def test_unsupported_protected_and_failed_updates_are_not_success(self):
        for behavior, status, code in (("unsupported", "unsupported", 1),
                                       ("protected", "ineffective", 1),
                                       ("error", "error", 2)):
            with self.subTest(behavior=behavior):
                self.env["BEHAVIOR"] = behavior
                result, report = self.run_check("-y", action="align")
                self.assertEqual(result.returncode, code)
                self.assertEqual(report["alignment"][0]["status"], status)
                self.assertEqual(report["differences"], 1)

    def test_yes_requires_align(self):
        result, _ = self.run_check("-y")
        self.assertEqual(result.returncode, 2)
        self.assertEqual(self.writes(), [])


if __name__ == "__main__":
    unittest.main()

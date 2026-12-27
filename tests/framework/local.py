"""Disposable hosts, synthetic credentials, no real agents or service manager."""
import json
from pathlib import Path
import tempfile
import unittest

from managed_usage import transcript
from support import Host, http, until


class LocalSettings(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.host = Host(directory.name, "workbench", "standalone")
        self.addCleanup(self.host.stop)

    def web(self, command, expected=200, proof=None, cookie=None):
        host = self.host
        code, headers, body = http(host.base, "/api/v1/local", proof or host.endpoint["web"],
                                   command, {"Cookie": cookie} if cookie else {})
        self.assertEqual(code, expected, command["action"])
        if code == 200:
            self.assertEqual(headers.get("Cache-Control"), "no-store")
        return json.loads(body), headers.get("Set-Cookie")

    def test_browser_access_survives_restart_until_revoked(self):
        host = self.host.start()
        link = host.endpoint["web"]
        self.web({"action": "remember", "label": "test", "days": 0}, 400)
        self.web({"action": "remember", "label": "test", "days": 91}, 400)
        self.web({"action": "remember", "label": "test", "days": 1, "node": "foreign"}, 400)
        remember = {"action": "remember", "label": "desktop", "days": 7}
        preview, header = self.web(remember)
        self.assertEqual(preview["status"], "preview")
        self.assertIsNone(header)
        self.assertEqual(host.json("session", "list")["result"]["devices"], [])
        confirm = {"action": "confirm", "operation_id": preview["operation_id"]}
        answer, header = self.web(confirm)
        self.web(confirm, 409)
        self.assertIn("HttpOnly", header)
        self.assertIn("SameSite=Strict", header)
        self.assertIn("Max-Age=604800", header)
        proof = answer["result"]["proof"]
        cookie = header.split(";")[0]
        device = answer["result"]["device"]

        def status(route="/api/v1/snapshot", payload=None):
            return http(host.base, route, proof, payload, {"Cookie": cookie})[0]

        self.assertEqual(status(), 200)
        self.assertEqual(http(host.base, "/api/v1/snapshot", proof)[0], 401)
        self.assertEqual(http(host.base, "/api/v1/snapshot", extra={"Cookie": cookie})[0], 401)
        self.assertEqual(status("/internal", {}), 401)
        for cap in ("account.resolve", "plugin.authorize"):
            self.assertEqual(status("/api/v1/invoke", {"capability": cap}), 403)
        self.web(remember, 403, proof, cookie)
        preview, _ = self.web(remember)
        self.web({"action": "confirm", "operation_id": preview["operation_id"]}, 403, proof, cookie)
        self.assertEqual(host.json("session", "list")["result"]["devices"], [device])
        for text in [json.dumps(host.json("audit")), json.dumps(host.json("session", "list")),
                     host.run("capabilities").stdout]:
            self.assertNotIn(proof, text)
            self.assertNotIn(cookie.split("=")[1], text)
        for file in host.home.glob("host.sqlite3*"):
            self.assertNotIn(proof.encode(), file.read_bytes())
            self.assertNotIn(cookie.split("=")[1].encode(), file.read_bytes())
        host.stop()
        host.start()
        self.assertEqual(http(host.base, "/api/v1/snapshot", link)[0], 401)
        self.assertEqual(status(), 200)
        result, _ = self.web({"action": "sessions"}, 200, proof, cookie)
        self.assertEqual(result["result"]["current"], device["id"])
        self.assertEqual(host.json("session", "revoke", device["id"])["status"], "preview")
        self.assertEqual(status(), 200)
        host.json("session", "revoke", device["id"], "--apply")
        self.assertEqual(status(), 401)
        host.stop()
        self.assertEqual(host.json("session", "list")["result"]["devices"], [])
        host.start()
        self.assertEqual(status(), 401)

    def test_changes_are_explicit_and_reconfigure_the_worker(self):
        host = self.host
        host.quota_plugin()
        host.json("plugin", "disable", "antigravity", "--apply")
        transcript("codex", host.root / ".codex", "event")
        self.assertFalse(host.json("collection", "status")["result"]["configured"])
        host.run("collection", "set", "--seconds", "9", "--apply", fail=True)
        host.run("--node", "foreign", "collection", "set", "--usage", "true", "--apply", fail=True)
        host.start()
        change = {"action": "configure", "revision": 0,
                  "schedule": {"usage": False, "quota": True, "seconds": 3600}}
        first, _ = self.web(change)
        stale, _ = self.web(change)
        self.assertEqual(first["status"], "preview")
        for _ in range(2):
            self.assertFalse(self.web({"action": "collection"})[0]["result"]["configured"])
            self.assertEqual(host.invoke("telemetry.quota")["observations"], [])
            self.assertEqual(host.invoke("telemetry.summary")["requests"], 0)
        self.web({"action": "confirm", "operation_id": first["operation_id"]})
        self.web({"action": "confirm", "operation_id": stale["operation_id"]}, 409)
        until(lambda: host.invoke("telemetry.quota")["observations"], "synthetic quota only")
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 0)
        health = host.invoke("telemetry.health", app="codex")
        self.assertTrue(health["scheduled"] and health["quota"])
        self.assertFalse(health["scheduled_usage"])
        args = ["collection", "set", "--usage", "true", "--quota", "false", "--seconds", "120"]
        self.assertEqual(host.json(*args)["status"], "preview")
        self.assertEqual(host.json("collection", "status")["result"]["revision"], 1)
        host.json(*args, "--apply")
        until(lambda: host.invoke("telemetry.summary")["requests"] == 1, "immediate local indexing")
        self.assertEqual(len(host.invoke("telemetry.quota")["observations"]), 1)
        status = host.json("collection", "status")["result"]
        self.assertEqual(status["effective"], {"usage": True, "quota": False, "seconds": 120})
        self.assertTrue(any(row["app"] == "codex" and row["usage"]["last_success"]
                            for row in status["progress"]))
        host.stop()
        host.env.update(AGENTDROME_SYNC_SECONDS="0", AGENTDROME_SYNC_QUOTA="1")
        host.start()
        result, _ = self.web({"action": "collection"})
        settings = result["result"]
        self.assertEqual(settings["saved"], status["saved"])
        self.assertFalse(settings["effective"]["usage"] or settings["effective"]["quota"])
        self.assertEqual(settings["overrides"], ["AGENTDROME_SYNC_SECONDS", "AGENTDROME_SYNC_QUOTA"])
        self.assertFalse(host.invoke("telemetry.health", app="codex")["scheduled"])
        self.assertEqual(len(host.invoke("telemetry.quota")["observations"]), 1)

    def test_service_never_changes_a_foreign_file_or_user_data(self):
        host = self.host
        fake = host.root / "tools"
        fake.mkdir()
        host.env.update(PATH=str(fake) + ":/usr/bin:/bin",
                        XDG_CONFIG_HOME=str(host.root / "config"))
        for name in ("systemctl", "loginctl"):
            program = fake / name
            program.write_text("""#!/bin/sh
echo "$0 $*" >> "$HOME/commands"
case "$*" in
  *show-user*) echo yes ;;
  *show*) echo ActiveState=active; echo SubState=running; echo UnitFileState=enabled ;;
  *daemon-reload*) [ ! -f "$HOME/fail" ] ;;
esac
""")
            program.chmod(0o700)
        log = host.root / "commands"
        install = host.json("service", "install", "--port", "7820")
        unit = Path(install["path"])
        self.assertTrue(unit.is_relative_to(host.root))
        self.assertFalse(unit.exists() or log.exists())
        host.run("--node", "foreign", "service", "install", "--apply", fail=True)
        host.json("service", "install", "--port", "7820", "--apply")
        original = unit.read_text()
        self.assertIn(' --home "' + str(host.home) + '" serve --port 7820', original)
        self.assertNotIn("token", original)
        (host.root / "fail").touch()
        host.run("service", "install", "--port", "7840", "--apply", fail=True)
        self.assertEqual(unit.read_text(), original)
        (host.root / "fail").unlink()
        for action in ("enable", "start", "restart", "stop", "disable"):
            before = log.read_text()
            self.assertEqual(host.json("service", action)["status"], "preview")
            self.assertEqual(log.read_text(), before)
            host.json("service", action, "--apply")
        self.assertNotIn("enable-linger", log.read_text())
        host.json("service", "enable", "--linger", "--apply")
        self.assertIn("loginctl enable-linger", log.read_text())
        status = host.json("service", "status")
        self.assertEqual(status["manager"]["active"], "active")
        self.assertTrue(status["manager"]["linger"])
        unit.write_text(original + "# user's edit\n")
        host.run("service", "uninstall", "--apply", fail=True)
        self.assertIn("user's edit", unit.read_text())
        unit.write_text(original)
        host.json("service", "uninstall", "--apply")
        self.assertFalse(unit.exists())
        self.assertFalse(host.json("service", "status")["installed"])
        self.assertIn("disable --now " + install["unit"], log.read_text())
        self.assertNotIn("disable-linger", log.read_text())
        self.assertEqual(host.json("capabilities")["node"]["id"], host.id)


if __name__ == "__main__":
    unittest.main()

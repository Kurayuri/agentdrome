#!/usr/bin/env python3
"""Isolated offline resource library, per-application files and undo."""
import hashlib
import json
import os
import subprocess
import tempfile
import unittest

from support import BIN, Host, port, until


def digest(content):
    return hashlib.sha256(content.encode()).hexdigest()


def prompt(name="review", content="First\n", version="1.0.0", revision=0):
    return dict(id=name, content=content, version=version, revision=revision, kind="prompt")


def skill(text):
    return "---\nname: lint\ndescription: Review a change\n---\n" + text


class Resources(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        node = self.node = Host(tmp.name, "worker", "node")
        self.addCleanup(node.stop)
        self.codex = node.root / ".codex"
        self.agy = node.root / ".gemini"
        for directory in [self.codex, self.agy]:
            directory.mkdir(mode=0o755)
        self.data = node.home / "data/resources"
        self.file = self.codex / "AGENTS.md"
        self.binary = BIN.with_name("agentdrome-resources")
        node.start()
        if not any(p["manifest"]["id"] == "resources" for p in node.json("plugin", "list")):
            node.json("plugin", "install", self.binary, "--trust")
            node.json("plugin", "enable", "resources", "--apply")
        self.assertTrue(self.run_op("list")["available"])

    def run_op(self, name, data=None, app="codex", **options):
        return self.node.invoke("resources." + name, data, app=app, **options)

    def write(self, name, data, app="codex"):
        return self.run_op(name, data, app, apply=True)

    def item(self, name="review", app="codex"):
        response = self.run_op("list", app=app)
        self.assertEqual(response["status"], "ok")
        return next(row for row in response["items"] if row["id"] == name)

    def stage(self, source, name, version, file, text):
        folder = self.data
        for segment in ["inbox", source, name, version]:
            folder = folder / segment
            folder.mkdir(mode=0o700, exist_ok=True)
        path = folder / file
        path.write_text(text)
        path.chmod(0o600)
        return path

    def raw(self, method, data, phase="query", env=None, **params):
        # Direct SDK frames exercise the extra guard for composed writes
        # without a top-level preview. All paths stay in this test's HOME.
        call = dict(capability="resources." + method, phase=phase, app="codex",
                    node=self.node.id, local_node=self.node.id, input=data, instance="default")
        request = dict(jsonrpc="2.0", id=1, method="invoke", params={**call, **params})
        execution = subprocess.run([self.binary], cwd=self.node.root, text=True, check=True,
            capture_output=True, timeout=8, input=json.dumps(request) + "\n",
            env={**self.node.env, "AGENTDROME_PLUGIN_DATA": str(self.data),
                 "AGENTDROME_HOST": str(BIN), **(env or {})})
        return json.loads(execution.stdout)

    def test_application_revisions_undo_and_unmanaged_paragraphs(self):
        original = b"# PRIVATE_NATIVE\r\nTail without newline"
        self.file.write_bytes(original)
        self.file.chmod(0o640)
        save = self.run_op("save", prompt())
        self.assertEqual(save["diff"]["added"], "First\n")
        self.assertEqual(self.run_op("list")["items"], [])
        old = self.write("save", prompt())
        deploy = dict(id="review", revision=old["revision"], enabled=True)
        plan = self.run_op("plan", deploy)
        self.assertNotIn("PRIVATE_NATIVE", json.dumps(plan))
        self.assertEqual(self.file.read_bytes(), original)
        applied = self.write("set", dict(deploy, expect=plan["expect"]))
        self.assertEqual(self.file.stat().st_mode & 0o777, 0o640)
        self.assertEqual(plan["rollback"], applied["rollback"])
        self.assertEqual(self.item()["rollback"], applied["rollback"])
        self.assertFalse(self.write("set", deploy)["changed"])
        first = self.file.read_bytes()
        self.assertTrue(first.startswith(original))
        self.assertFalse((self.agy / "config").exists())
        self.write("set", deploy, "agy")
        other = self.agy / "config/AGENTS.md"
        self.assertEqual(other.read_bytes(), first[len(original):])
        second = self.write("save", prompt("second", "Another instruction"))
        settings = dict(id="second", revision=second["revision"], enabled=True)
        self.write("set", settings)
        preserved = self.file.read_bytes() + b"\nUser addendum\r\n"
        replacement = self.file.with_suffix(".edit")
        replacement.write_bytes(preserved)
        replacement.chmod(0o640)
        replacement.replace(self.file)
        newer = self.write("save", prompt(content="New!", version="1.1.0", revision=old["revision"]))
        self.assertEqual(self.file.read_bytes(), preserved)
        self.assertEqual(self.item()["status"], "outdated")
        self.run_op("set", deploy, fail=True)
        deploy["revision"] = newer["revision"]
        update = self.write("set", deploy)
        undo = dict(id="review", receipt=update["rollback"]["receipt"])
        self.assertEqual(update["rollback"]["previous"]["version"], "1.0.0")
        self.assertEqual(self.file.read_bytes(), preserved.replace(b"First\n", b"New!"))
        self.assertEqual(self.item(app="agy")["deployed"]["version"], "1.0.0")
        self.run_op("rollback", undo, "agy", fail=True)
        restored = self.write("rollback", undo)
        self.assertEqual(restored["deployed"]["revision"], old["revision"])
        self.assertEqual(self.file.read_bytes(), preserved)
        self.run_op("rollback", undo, fail=True)
        # Restore in-place, before the second block and the unmanaged tail.
        disabled = self.write("set", dict(deploy, enabled=False))
        resume = dict(id="review", receipt=disabled["rollback"]["receipt"])
        remainder = self.file.read_bytes()
        self.file.write_bytes(remainder + b"Edited while disabled")
        self.run_op("rollback", resume, fail=True)
        self.assertEqual(self.file.read_bytes(), remainder + b"Edited while disabled")
        self.file.write_bytes(remainder)
        self.write("rollback", resume)
        self.assertEqual(self.file.read_bytes(), preserved)
        self.write("set", dict(settings, enabled=False))
        self.write("set", dict(deploy, enabled=False))
        self.assertEqual(self.file.read_bytes(), original + b"\nUser addendum\r\n")
        selected = dict(id="review", revision=newer["revision"])
        self.run_op("remove", selected, fail=True)
        self.write("set", dict(deploy, enabled=False), "agy")
        self.assertFalse(other.exists())
        self.write("remove", selected)
        self.assertEqual([i["id"] for i in self.run_op("list")["items"]], ["second"])
        self.assertNotIn("PRIVATE_NATIVE", (self.data / "catalog.json").read_text())
        self.assertNotIn("Another instruction", json.dumps(self.node.json("audit")))

    def test_named_source_skill_version_check_and_hand_edits(self):
        content = skill("Original\n")
        staged = self.stage("team", "lint", "1.0.0", "SKILL.md", content)
        spec = dict(source="team", id="lint", kind="skill", version="1.0.0", revision=0)
        self.run_op("install", spec, fail=True)
        self.run_op("install", dict(spec, sha256="0"*64), fail=True)
        saved = self.write("install", dict(spec, sha256=digest(content)))
        self.assertEqual(saved["sha256"], digest(content))
        inspect = dict(id="lint")
        self.assertEqual(self.run_op("check", inspect)["status"], "current")
        staged.write_text(skill("Changed at source"))
        self.assertEqual(self.run_op("check", inspect)["status"], "changed")
        self.run_op("install", dict(spec, sha256=digest(staged.read_text()),
                                   revision=saved["revision"]), fail=True)
        staged2 = self.stage("team", "lint", "1.2.0", "SKILL.md", skill("Upgrade"))
        self.assertEqual(self.run_op("check", dict(inspect, version="1.2.0"))["status"], "newer")
        deploy = dict(id="lint", revision=saved["revision"], enabled=True)
        active = self.write("set", deploy, "agy")
        location = self.agy / "config/skills/lint/SKILL.md"
        self.assertEqual(location.read_text(), content)
        self.assertFalse((self.codex / "skills").exists())
        extra = location.with_name("notes")
        extra.write_text("My notes")
        self.assertEqual(self.item("lint", "agy")["status"], "modified")
        self.run_op("set", dict(deploy, enabled=False), "agy", fail=True)
        extra.unlink()
        updated = self.write("install", dict(spec, version="1.2.0", revision=saved["revision"],
                                             sha256=digest(staged2.read_text())))
        selected = dict(id="lint", revision=updated["revision"])
        self.assertEqual(self.run_op("get", inspect)["content"], staged2.read_text())
        location.write_text("Hand-edited body")
        self.run_op("set", dict(selected, enabled=True), "agy", fail=True)
        self.run_op("rollback", dict(id="lint", receipt=active["rollback"]["receipt"]), "agy", fail=True)
        detached = self.write("detach", selected, "agy")
        self.assertTrue(detached["may_remain_active"])
        self.assertEqual(self.item("lint", "agy")["status"], "conflict")
        self.write("remove", selected)
        self.assertEqual(location.read_text(), "Hand-edited body")
        self.assertTrue(staged.exists() and staged2.exists())

    def test_preview_and_child_writes_are_pinned(self):
        staged = self.stage("local", "review", "1.0.0", "PROMPT.md", "Review\n")
        spec = dict(source="local", id="review", kind="prompt", version="1.0.0", revision=0)
        def preview(name, data):
            return self.node.json("invoke", "resources." + name, "--app", "codex",
                                  "--input", "-", stdin=json.dumps(data))["operation_id"]
        pending = preview("install", spec)
        staged.write_text("Edited after preview")
        self.assertIn("conflict", self.node.run("confirm", pending, fail=True).stderr)
        original = self.write("install", spec)
        deploy = dict(id="review", revision=original["revision"], enabled=True)
        pending = preview("set", deploy)
        plan = self.run_op("plan", deploy)
        self.file.write_text("")
        self.file.chmod(0o600)
        self.assertIn("conflict", self.node.run("confirm", pending, fail=True).stderr)
        self.assertIn("error", self.raw("set", deploy, "apply"))
        self.assertIn("error", self.raw("set", dict(deploy, expect=plan["expect"]), "apply"))
        self.assertIn("error", self.raw("save", prompt("unconfirmed"), "apply"))
        fresh = self.run_op("plan", deploy)
        result = self.raw("set", dict(deploy, expect=fresh["expect"]), "apply")["result"]
        self.assertEqual(result["rollback"], fresh["rollback"])
        receipt = dict(id="review", receipt=result["rollback"]["receipt"])
        reverted = self.raw("rollback", receipt, "apply")["result"]
        self.assertFalse(reverted["enabled"])
        self.assertIsNone(reverted["rollback"])
        self.assertIsNone(reverted["deployed"])
        self.assertEqual(self.file.read_bytes(), b"")
        self.assertIn("error", self.raw("rollback", receipt, "apply"))

    def test_unsafe_sources_native_conflicts_and_boundaries(self):
        source = self.stage("local", "review", "1.0.0", "PROMPT.md", "Synthetic template")
        spec = dict(source="local", id="review", kind="prompt", version="1.0.0", revision=0)
        for bad in [dict(id=".."), dict(source="../test"), dict(version="../../other"),
                    dict(source="https://example.invalid"), dict(path="/outside")]:
            self.assertIn("error", self.raw("install", {**spec, **bad}, "preview"))
        def refused():
            self.assertIn("error", self.raw("install", spec, "preview"))
        extra = source.with_name("unused.sh")
        extra.write_text("unused")
        refused()
        extra.unlink()
        for mode in [0o644, 0o700]:
            source.chmod(mode)
            refused()
        source.chmod(0o600)
        original = self.node.root / "private"
        source.rename(original)
        source.symlink_to(original)
        refused()
        source.unlink()
        os.link(original, source)
        refused()
        source.unlink()
        os.mkfifo(source, 0o600)
        refused()
        source.unlink()
        source.write_bytes(b"x"*32769)
        source.chmod(0o600)
        refused()
        self.assertEqual(original.read_text(), "Synthetic template")
        self.write("save", prompt())
        enable = dict(id="review", revision=1, enabled=True)
        self.file.symlink_to(original)
        self.run_op("set", enable, fail=True)
        self.file.unlink()
        os.link(original, self.file)
        self.assertIn("error", self.raw("plan", enable))
        self.file.unlink()
        self.file.write_text("<!-- agentdrome:prompt:review:begin -->\n")
        self.file.chmod(0o664)
        self.assertEqual(self.item()["status"], "unavailable")
        self.file.chmod(0o644)
        self.assertEqual(self.item()["status"], "conflict")
        self.file.unlink()
        self.write("set", enable)
        edited = self.file.read_text().replace("First", "Manual")
        self.file.write_text(edited)
        self.assertEqual(self.item()["status"], "modified")
        self.run_op("set", dict(enable, enabled=False), fail=True)
        self.assertEqual(self.file.read_text(), edited)
        for params in [dict(local_node=""), dict(node="other"), dict(app="other"), dict(instance="remote")]:
            self.assertIn("error", self.raw("list", {}, **params))
        here = self.node.root / "alias"
        here.symlink_to(self.codex)
        self.assertIn("error", self.raw("plan", enable, env={"AGENTDROME_CODEX_HOME": str(here)}))
        self.assertEqual(original.read_text(), "Synthetic template")

    def test_template_revision_rules_and_catalog_integrity(self):
        initial = prompt(version="1.9.0")
        saved = self.write("save", initial)
        revision = saved["revision"]
        same = dict(initial, revision=revision)
        self.assertFalse(self.run_op("save", same)["changed"])
        self.assertEqual(self.run_op("check", {"id": "review"})["status"], "editor")
        for invalid in [dict(content="same version"), dict(version="1.9.0-rc.1"),
                        dict(version="1.9.1+build"), dict(version="1.9.1", revision=0),
                        dict(version="1.9.1", content="<!-- agentdrome:prompt:review:end -->"),
                        dict(kind="skill", version="1.10.0"),
                        dict(version="1.9.1", content="宽" * 11000)]:
            self.assertIn("error", self.raw("save", {**same, **invalid}, "preview"))
        updated = self.write("save", dict(same, version="1.10.0", content="Revised"))
        self.assertGreater(updated["revision"], revision)
        self.run_op("remove", dict(id="review", revision=revision), fail=True)
        self.assertFalse(self.file.exists())
        setting = dict(id="review", revision=updated["revision"], enabled=True)
        self.file.write_bytes(b"unsupported\x00document")
        self.file.chmod(0o600)
        self.assertIn("error", self.raw("plan", setting))
        self.assertEqual(self.file.read_bytes(), b"unsupported\x00document")
        catalog = self.data / "catalog.json"
        registered = catalog.read_bytes()
        self.assertEqual(catalog.stat().st_mode & 0o777, 0o600)
        self.assertIn("error", self.raw("list", {}, node="other", local_node="other"))
        catalog.write_bytes(registered.replace(b"Revised", b"Altered"))
        self.assertIn("error", self.raw("list", {}))
        catalog.write_bytes(registered)
        catalog.chmod(0o644)
        self.assertIn("error", self.raw("list", {}))
        catalog.chmod(0o600)
        moved = self.node.root / "saved-catalog"
        catalog.rename(moved)
        catalog.symlink_to(moved)
        self.assertIn("error", self.raw("list", {}))
        self.assertEqual(moved.read_bytes(), registered)

    def test_hub_cannot_read_or_publish_on_node(self):
        self.write("save", prompt())
        self.node.stop()
        hub = Host(self.node.root.parent, "central", "hub")
        self.addCleanup(hub.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(self.node)
        self.node.pair(hub, "wss://" + address)
        hub.start("--peer-listen", address)
        self.node.start()
        until(lambda: hub.online(self.node), "paired node")
        for name, data in [("list", {}), ("get", {"id":"review"}),
                           ("set", dict(id="review", revision=1, enabled=True))]:
            result = hub.invoke("resources." + name, data, app="codex", target=self.node.id, fail=True)
            self.assertIn("forbidden", result)
        self.assertFalse(self.file.exists())


if __name__ == "__main__":
    unittest.main()

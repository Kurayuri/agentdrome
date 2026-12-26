"""Local, synthetic project approvals. No client launch, upstream or real configuration."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from support import BIN, Host


GRANTS = (
    "provider.selection", "instance.list", "mcp.list", "mcp.plan", "mcp.sync", "mcp.rollback",
    "resources.list", "resources.plan", "resources.set", "resources.rollback",
)


def key(item):
    return {"kind": item["kind"], "id": item["id"]}


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux client adapters")
class Projects(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = tmp.name
        self.h = self.node("first")
        self.project = self.h.root / "private project"
        self.project.mkdir()
        self.where = {"workspace": str(self.project)}
        self.store = self.h.home / "data/projects/projects-codex.json"
        self.config = self.h.root / ".codex/config.toml"
        self.text = self.h.root / ".codex/AGENTS.md"

    def node(self, name):
        host = Host(self.root, name, "standalone")
        self.addCleanup(host.stop)
        for directory in (".codex", ".gemini"):
            (host.root / directory).mkdir(mode=0o700)
        host.start()
        registered = {p["manifest"]["id"] for p in host.json("plugin", "list")}
        for plugin in ("mcp", "resources", "projects"):
            if plugin not in registered:
                flags = [arg for dep in GRANTS for arg in ("--allow", dep)] if plugin == "projects" else []
                host.json("plugin", "install", BIN.with_name("agentdrome-" + plugin), "--trust", *flags)
                host.json("plugin", "enable", plugin, "--apply")
        return host

    def invoke(self, name, data=None, app="codex", host=None, **options):
        result = (host or self.h).invoke("projects." + name, data, app=app, **options)
        for private in ("PRIVATE_INSTRUCTIONS", "MCP_PRIVATE_TOKEN", "example.invalid", "PRIVATE_USER_TEXT"):
            self.assertNotIn(private, json.dumps(result))
        return result

    def server(self, name="docs", host=None):
        result = (host or self.h).invoke("mcp.save", {
            "id": name, "revision": 0, "transport": "http", "url": "https://example.invalid/mcp",
            "bearer_token_env_var": "MCP_PRIVATE_TOKEN",
        }, app="codex", apply=True)
        return dict(kind="mcp", id=name, revision=result["revision"], enabled=True)

    def asset(self, name="review", kind="prompt", host=None, content="PRIVATE_INSTRUCTIONS\n"):
        if kind == "skill":
            content = f"---\nname: {name}\ndescription: Local test\n---\n" + content
        result = (host or self.h).invoke("resources.save", dict(
            id=name, revision=0, version="1.2.3", kind=kind, content=content), app="codex", apply=True)
        return dict(kind=kind, id=name, revision=result["revision"], enabled=True)

    def save(self, items, revision=0, **params):
        data = dict(if_revision=revision, items=items, **params)
        return self.invoke("save", data, apply=True)["revision"]

    def item(self, name, app="codex", **scope):
        return next(row for row in self.invoke("plan", scope, app=app)["items"] if row["id"] == name)

    def prepare(self, name, app="codex", **scope):
        row = self.item(name, app=app, **scope)
        self.assertEqual(row["status"], "ready", row)
        self.assertTrue(row["shared"])
        review = row["review"]
        native = self.h.invoke(review["capability"], review["input"], app=app)
        return dict(**scope, **key(row), expect=row["expect"], review=native["expect"])

    def test_approval_and_independent_undo(self):
        server, prompt = self.server(), self.asset()
        self.assertFalse(self.store.exists())
        save = dict(if_revision=0, items=[server, prompt])
        self.assertFalse(self.invoke("save", save)["native_changes"])
        self.assertFalse(self.store.exists())
        self.save([server, prompt])
        self.config.write_text("# PRIVATE_USER_TEXT\n")
        self.config.chmod(0o600)
        self.text.write_text("PRIVATE_USER_TEXT\n")
        self.text.chmod(0o600)
        one = self.prepare("docs")
        self.assertEqual(self.invoke("apply", one)["scope"], "default_client")
        self.invoke("apply", dict(one, review="0"*64), apply=True, fail=True)
        self.assertEqual(self.config.read_text(), "# PRIVATE_USER_TEXT\n")
        self.assertFalse(self.invoke("history")["records"])
        mcp = self.invoke("apply", one, apply=True)
        self.assertEqual(mcp["status"], "applied")
        self.assertEqual(self.item("docs")["status"], "matched")
        self.assertIn("mcp_servers.docs", self.config.read_text())
        self.invoke("apply", one, apply=True, fail=True)
        two = self.prepare("review")
        self.assertEqual(self.invoke("apply", two)["scope"], "user")
        text = self.invoke("apply", two, apply=True)
        self.assertIn("PRIVATE_INSTRUCTIONS", self.text.read_text())
        self.invoke("rollback", {"receipt": mcp["receipt"]}, apply=True)
        self.assertNotIn("mcp_servers.docs", self.config.read_text())
        self.assertIn("PRIVATE_INSTRUCTIONS", self.text.read_text())
        self.invoke("rollback", {"receipt": text["receipt"]}, apply=True)
        self.assertEqual(self.text.read_text(), "PRIVATE_USER_TEXT\n")
        self.invoke("rollback", {"receipt": text["receipt"]}, fail=True)
        self.assertEqual([r["status"] for r in self.invoke("history")["records"]],
                         ["rolled_back", "rolled_back"])
        self.assertNotIn("PRIVATE_", self.store.read_text())
        self.assertEqual(self.store.stat().st_mode & 0o777, 0o600)


    def test_disable_and_restore_a_managed_server(self):
        server = self.server()
        profile = self.save([server])
        self.invoke("apply", self.prepare("docs"), apply=True)
        self.save([dict(server, enabled=False)], profile)
        disabled = self.invoke("apply", self.prepare("docs"), apply=True)
        self.assertIn("enabled = false", self.config.read_text())
        self.invoke("rollback", dict(receipt=disabled["receipt"]), apply=True)
        row = self.h.invoke("mcp.status", dict(id="docs"), app="codex")
        self.assertTrue(row["enabled"])
        self.assertEqual(row["managed_revision"], server["revision"])
        self.assertIsNone(row["receipt"])

    def test_precedence_and_profile_identity(self):
        mcp, skill = self.server(), self.asset("lint", "skill")
        global_rev = self.save([mcp, skill])
        local = dict(**self.where, if_global_revision=global_rev)
        current = self.save([dict(mcp, enabled=False)], **local)
        self.assertEqual(self.item("docs", **self.where)["source"], "workspace")
        self.assertFalse(self.item("docs", **self.where)["enabled"])
        self.assertEqual(self.item("lint", **self.where)["source"], "global")
        self.assertTrue(self.item("docs")["enabled"])
        self.assertFalse(self.invoke("list", app="agy")["profiles"])
        # Sharing a single ID across the skill/prompt namespace is a conflict.
        self.invoke("save", dict(**local, if_revision=current,
                    items=[dict(skill, kind="prompt")]), apply=True, fail=True)
        self.invoke("save", dict(**local, if_revision=current, items=[mcp, mcp]), fail=True)
        self.invoke("save", dict(**local, if_revision=0, items=[]), apply=True, fail=True)
        stale = self.prepare("lint", **self.where)
        new_global = self.save([mcp, skill], global_rev)
        self.invoke("apply", stale, apply=True, fail=True)
        self.invoke("remove", dict(**local, if_revision=current), apply=True, fail=True)
        local["if_global_revision"] = new_global
        current = self.save([], current, inherit=False, **local)
        self.assertEqual(self.invoke("plan", self.where)["items"], [])
        self.project.rename(self.h.root / "earlier-project")
        self.project.mkdir()
        self.invoke("plan", self.where, fail=True)
        self.assertTrue(any(r["workspace_changed"] for r in self.invoke("list")["profiles"]))
        self.invoke("remove", dict(**local, if_revision=current), apply=True)
        self.assertEqual(self.item("docs", **self.where)["source"], "global")
        self.assertFalse(list(self.project.iterdir()))

    def test_inherited_kind_collisions_are_rejected_in_both_save_orders(self):
        prompt = dict(kind="prompt", id="review", revision=1, enabled=True)
        skill = dict(prompt, kind="skill")
        server = self.server()
        local = self.save([prompt, server], inherit=True, if_global_revision=0, **self.where)
        previous = self.store.read_bytes()
        self.invoke("save", dict(if_revision=0, items=[skill]), fail=True)
        self.assertEqual(self.store.read_bytes(), previous)
        self.assertEqual(self.item(server["id"], **self.where)["status"], "ready")
        local = self.save([prompt, server], revision=local, inherit=False,
                          if_global_revision=0, **self.where)
        glob = self.save([skill])
        self.assertEqual(self.item("review", **self.where)["kind"], "prompt")
        self.assertEqual(self.item("review")["kind"], "skill")
        self.invoke("save", dict(if_revision=local, if_global_revision=glob, inherit=True,
                                 items=[prompt], **self.where), fail=True)
        self.assertEqual(self.item(server["id"], **self.where)["status"], "ready")

    def test_independent_provider_and_instance_checks(self):
        h = self.h
        account = h.invoke("account.save", {"app":"codex", "name":"local", "kind":"native",
                                           "custody":"local"}, apply=True)
        provider = h.invoke("provider.save", {"name":"p", "app":"codex", "protocol":"native",
            "model":"demo", "account_id":account["id"]}, apply=True)
        instance = h.invoke("instance.save", {"name":"a", "project":str(self.project),
            "account_id":account["id"]}, app="codex", apply=True)["instance"]
        p, i = (dict(kind=k, id=r["id"], revision=r["revision"])
                for k, r in [("provider", provider), ("instance", instance)])
        self.save([p, i], if_global_revision=0, **self.where)
        result = self.invoke("plan", self.where)
        self.assertNotIn(account["id"], json.dumps(result))
        self.assertEqual([r["status"] for r in result["items"]], ["manual", "manual"])
        self.assertEqual([r["scope"] for r in result["items"]], ["managed_cli", "explicit_instance"])
        self.invoke("apply", dict(**self.where, **key(p), expect="0"*64, review="0"*64), fail=True)
        self.invoke("export", dict(**self.where, include=[key(i)]), fail=True)
        package = self.invoke("export", dict(**self.where, include=[key(p)]))
        self.assertEqual(package["items"], [p])
        self.assertFalse(self.invoke("import", dict(bundle=package, if_revision=0))["safe"])
        self.assertNotIn(str(self.project), json.dumps(package))
        self.assertIsNone(h.invoke("provider.selection", app="codex")["active"])
        h.invoke("provider.remove", {"id": p["id"]}, app="codex", apply=True)
        self.assertEqual(self.item(p["id"], **self.where)["reason"], "provider_or_access_missing")

    def test_bounded_public_exchange_requires_local_choices(self):
        mcp, prompt, skipped = self.server(), self.asset(), self.asset("skip")
        self.save([mcp, prompt, skipped], **self.where, if_global_revision=0)
        selected = dict(**self.where, include=[key(mcp), key(prompt)])
        self.invoke("export", self.where, fail=True)
        bundle = self.invoke("export", selected)
        self.assertEqual(set(bundle), {"format", "app", "items"})
        self.assertEqual(set(bundle["items"][0]), {"id", "kind", "enabled", "digest"})
        self.assertEqual(set(bundle["items"][1]), {"id", "kind", "version", "enabled", "sha256"})
        self.assertNotIn("skip", json.dumps(bundle))
        self.assertNotIn(str(self.h.root), json.dumps(bundle))
        other = self.node("second")
        transfer = dict(bundle=bundle, if_revision=0)
        self.assertFalse(self.invoke("import", transfer, host=other)["safe"])
        self.invoke("import", transfer, host=other, apply=True, fail=True)
        self.assertFalse(self.invoke("list", host=other)["profiles"])
        # The receiving catalog has its own revision numbers.
        self.asset("unrelated", host=other)
        here = self.asset(host=other)
        local = self.server(host=other)
        transfer["bindings"] = [dict(**key(mcp), target_id=local["id"], revision=local["revision"])]
        # Renaming a public reference must not reuse a different server's digest.
        renamed = dict(transfer, bindings=[dict(transfer["bindings"][0], id="other")],
                       bundle=dict(bundle, items=[dict(bundle["items"][0], id="other")]))
        self.assertEqual(self.invoke("import", renamed, host=other)["issues"][0]["reason"], "digest_mismatch")
        self.invoke("import", renamed, host=other, apply=True, fail=True)
        for invalid in (dict(bundle, workspace=str(self.project)), dict(bundle, app="agy"),
                        dict(bundle, items=[dict(bundle["items"][0], command="no")] )):
            self.invoke("import", dict(transfer, bundle=invalid), host=other, apply=True, fail=True)
        wrong = dict(bundle, items=[bundle["items"][0], dict(bundle["items"][1], sha256="0"*64)])
        self.assertFalse(self.invoke("import", dict(transfer, bundle=wrong), host=other)["safe"])
        self.assertTrue(self.invoke("import", transfer, host=other)["safe"])
        self.invoke("import", transfer, host=other, apply=True)
        self.assertEqual(self.invoke("list", host=other)["profiles"][0]["items"], [local, here])
        self.assertFalse((other.root / ".codex/config.toml").exists())
        self.assertFalse((other.root / ".codex/AGENTS.md").exists())

    def test_other_apps_and_changed_catalog_cannot_erase_history(self):
        docs, prompt = self.server(), self.asset()
        saved = self.invoke("save", dict(if_revision=0, items=[docs, prompt]), app="agy", apply=True)
        self.assertEqual(self.item("docs", app="agy")["reason"], "unsupported_reference")
        action = self.prepare("review", app="agy")
        result = self.invoke("apply", action, app="agy", apply=True)
        file = self.h.root / ".gemini/config/AGENTS.md"
        self.assertIn("PRIVATE_INSTRUCTIONS", file.read_text())
        self.assertFalse(self.text.exists())
        undo = dict(receipt=result["receipt"])
        self.invoke("rollback", undo, app="codex", fail=True)
        self.invoke("remove", {"if_revision":saved["revision"]}, app="agy", apply=True)
        self.assertIn("PRIVATE_INSTRUCTIONS", file.read_text())
        self.invoke("rollback", undo, app="agy", apply=True)
        self.assertFalse(file.exists())

    def test_upgrade_undo_restores_the_deployed_version_only(self):
        item = self.asset("lint", "skill")
        profile = self.save([item])
        first = self.invoke("apply", self.prepare("lint"), apply=True)
        next_version = self.h.invoke("resources.save", dict(id="lint", revision=item["revision"],
            version="2.0.0", kind="skill",
            content="---\nname: lint\ndescription: Local test\n---\nReplacement\n"),
            app="codex", apply=True)
        self.assertEqual(self.item("lint")["reason"], "stale_revision")
        self.save([dict(item, revision=next_version["revision"])], profile)
        second = self.invoke("apply", self.prepare("lint"), apply=True)
        self.invoke("rollback", dict(receipt=first["receipt"]), fail=True)
        self.invoke("rollback", dict(receipt=second["receipt"]), apply=True)
        restored = self.h.invoke("resources.list", app="codex")["items"][0]
        self.assertEqual((restored["version"], restored["deployed"]["version"]), ("2.0.0", "1.2.3"))
        self.assertEqual(self.item("lint")["status"], "ready")

    def test_stale_shared_files_and_direct_replacements_are_preserved(self):
        prompts = [self.asset("one"), self.asset("two")]
        mcp = self.server()
        self.save([*prompts, mcp])
        first, second = (self.prepare(name) for name in ("one", "two"))
        record = self.invoke("apply", first, apply=True)
        self.invoke("apply", second, apply=True, fail=True)
        self.assertEqual(self.text.read_text().count("PRIVATE_INSTRUCTIONS"), 1)
        self.text.write_text(self.text.read_text().replace("PRIVATE_INSTRUCTIONS", "PRIVATE_USER_TEXT"))
        self.assertEqual(self.item("one")["status"], "blocked")
        self.invoke("rollback", {"receipt":record["receipt"]}, apply=True, fail=True)
        self.assertIn("PRIVATE_USER_TEXT", self.text.read_text())
        self.config.write_text('[mcp_servers.docs]\nurl="https://example.invalid/"\n')
        self.config.chmod(0o600)
        self.assertEqual(self.item("docs")["reason"], "unmanaged")
        self.config.write_text("# retained\n")
        self.h.invoke("mcp.save", {"id":"docs", "revision":mcp["revision"], "transport":"http",
            "url":"https://other.invalid/mcp"}, app="codex", apply=True)
        self.assertEqual(self.item("docs")["reason"], "stale_revision")


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux project plugin")
class ProjectProtocol(unittest.TestCase):
    """Fault injection at the plugin protocol. Never access a real client."""
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.env = {"HOME": directory.name, "AGENTDROME_HOME": directory.name,
                    "AGENTDROME_PLUGIN_DATA": directory.name, "AGENTDROME_HOST": str(BIN)}
        self.names = ["mcp." + suffix for suffix in ("list", "plan", "sync", "rollback")]
        self.resolved = {name: {"id": "mcp", "version": "1.0.0", "digest": "a"*64}
                         for name in self.names}
        self.item = dict(kind="mcp", id="docs", revision=2, enabled=True)
        self.plan_request = {"id": "docs", "revision": 2, "action": "enable"}
        self.receipt = "c"*64
        self.active = False
        self.lose = None
        self.writes = []
        self.where = {"workspace": str(self.root)}
        self.write("save", dict(items=[self.item], if_revision=0, if_global_revision=0, **self.where))

    def callback(self, name, body, phase):
        self.assertIn(name, self.resolved)
        self.assertNotIn(str(self.root), json.dumps(body))
        labels = dict(app="codex", scope="default_client")
        if name == "mcp.list":
            self.assertEqual(body, {})
            row = dict(id="docs", revision=2, digest="d"*64, managed=self.active,
                       status="matched" if self.active else "absent",
                       managed_revision=2 if self.active else None, enabled=True if self.active else None,
                       receipt=self.receipt if self.active else None, command="PRIVATE_DECLARATION")
            return dict(**labels, servers=[row])
        if name == "mcp.plan":
            self.assertEqual(body, self.plan_request)
            return dict(**labels, **body, safe=True, verified=False, changed=not self.active,
                        expect="e"*64, receipt=self.receipt if not self.active else None,
                        diff="PRIVATE_DECLARATION")
        self.assertEqual(phase, "apply")
        if name == "mcp.sync":
            self.assertEqual(body, dict(self.plan_request, expect="e"*64))
            self.active = True
        else:
            self.assertEqual(name, "mcp.rollback")
            self.assertEqual(body, dict(id="docs", receipt=self.receipt))
            self.active = False
        self.writes.append(name)
        return dict(**labels, id="docs", revision=2, verified=True, safe=True, changed=True,
                    action="enable" if self.active else "rollback", receipt=self.receipt)

    def raw(self, name, data, phase="query", preview=None, fail=False, **params):
        call = dict(capability="projects." + name, node="local", local_node="local", app="codex",
                    instance="default", phase=phase, input=data, preview=preview)
        frame = dict(jsonrpc="2.0", method="invoke", id=1, params=dict(call, **params),
                     resolved=self.resolved)
        with subprocess.Popen([BIN.with_name("agentdrome-projects")], cwd=self.root, env=self.env,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
            while True:
                proc.stdin.write(json.dumps(frame) + "\n")
                proc.stdin.flush()
                reply = json.loads(proc.stdout.readline())
                if "method" not in reply:
                    self.assertEqual(proc.wait(timeout=5), 0)
                    self.assertNotIn("PRIVATE_DECLARATION", json.dumps(reply))
                    self.assertEqual("error" in reply, fail, reply)
                    return reply.get("result")
                self.assertEqual(reply["method"], "host.call")
                child = reply["params"]
                result = self.callback(child["capability"], child["input"], phase)
                frame = {"jsonrpc":"2.0", "id":reply["id"]}
                if self.lose == child["capability"]:
                    frame["error"] = {"code":-32001, "message":"PRIVATE_DECLARATION"}
                else:
                    frame["result"] = result

    def write(self, name, data, fail=False):
        preview = self.raw(name, data, "preview")
        return self.raw(name, data, "apply", preview=preview, fail=fail)

    def plan(self):
        return self.raw("plan", self.where)["items"][0]

    def action(self):
        return dict(**self.where, **key(self.item), expect=self.plan()["expect"], review="e"*64)

    def test_approval_binds_owner_grants_and_home(self):
        action = self.action()
        preview = self.raw("apply", action, "preview")
        self.raw("apply", action, "apply", fail=True)
        self.raw("apply", action, "apply", preview=dict(preview, scope="project"), fail=True)
        self.raw("plan", self.where, node="other", fail=True)
        self.raw("plan", self.where, node="other", local_node="other", fail=True)
        self.raw("plan", self.where, instance="desktop", fail=True)
        for name in self.names:
            original = self.resolved.pop(name)
            self.assertEqual(self.plan()["reason"], "missing_access")
            self.resolved[name] = dict(original, id="other")
            self.assertEqual(self.plan()["reason"], "owner_changed")
            self.resolved[name] = original
        for field, value in (("version", "2.0.0"), ("digest", "b"*64)):
            for owner in self.resolved.values():
                owner[field] = value
            self.assertNotEqual(self.plan()["expect"], action["expect"])
            self.raw("apply", action, "apply", preview=preview, fail=True)
        self.assertFalse(self.writes)
        self.assertEqual(self.raw("history", {})["records"], [])

    def test_unknown_commit_and_undo_are_reconciled_never_reissued(self):
        action = self.action()
        self.lose = "mcp.sync"
        self.write("apply", action, fail=True)
        self.assertTrue(self.active)
        entry = self.raw("history", {})["records"][0]
        self.assertTrue(entry["requires_review"])
        self.assertEqual(self.plan()["reason"], "review_previous")
        receipt = dict(receipt=entry["receipt"])
        self.raw("apply", action, "preview", fail=True)
        self.raw("rollback", receipt, "preview", fail=True)
        self.raw("review", receipt, "preview", fail=True)
        confirmed = dict(receipt, reviewed=True)
        self.assertEqual(self.write("review", confirmed)["status"], "applied")
        old = self.resolved["mcp.rollback"]
        self.resolved["mcp.rollback"] = dict(old, digest="f"*64)
        self.raw("rollback", receipt, "preview", fail=True)
        self.resolved["mcp.rollback"] = old
        self.lose = "mcp.rollback"
        self.write("rollback", receipt, fail=True)
        self.assertFalse(self.active)
        self.assertEqual(self.write("review", confirmed)["status"], "rolled_back")
        self.assertNotEqual(self.plan()["expect"], action["expect"])
        self.assertEqual(self.writes, ["mcp.sync", "mcp.rollback"])
        self.assertNotIn("PRIVATE_DECLARATION", (self.root / "projects-codex.json").read_text())

    def test_unknown_without_exact_receipt_never_becomes_confirmed(self):
        self.lose = "mcp.sync"
        self.write("apply", self.action(), fail=True)
        self.receipt = "b"*64
        receipt = self.raw("history", {})["records"][0]["receipt"]
        outcome = self.write("review", dict(receipt=receipt, reviewed=True))
        self.assertEqual(outcome["status"], "reviewed")
        self.raw("rollback", dict(receipt=receipt), "preview", fail=True)
        self.assertEqual(self.writes, ["mcp.sync"])


if __name__ == "__main__":
    unittest.main()

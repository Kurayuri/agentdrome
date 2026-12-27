"""Switch only managed selections in disposable homes. No official client or login."""
from concurrent.futures import ThreadPoolExecutor, TimeoutError
import json
from pathlib import Path
import tempfile
import time
import unittest
import uuid

from host import probe
from managed_instances import CLIENT
from native import CodexServer
from provider_tools import serve
from support import BIN, Host, until
from usage_attribution import write_session

SECRET = "synthetic-never-export-this-key"
OWNER = {"codex": "codex", "agy": "antigravity"}


def command(app, reverse=False):
    endpoints = (OWNER[app], app + "-managed")
    return ("plugin", "replace", *(reversed(endpoints) if reverse else endpoints),
            "--group", "managed", "--app", app)


def files(directory):
    return {p.relative_to(directory): p.read_bytes() for p in directory.rglob("*") if p.is_file()}


def interruptible(binary, marker):
    """Relay to the real candidate. Inject only the requested fault in its reply."""
    return f'''#!/usr/bin/python3
import json, pathlib, subprocess, sys, time
mode = pathlib.Path({str(marker)!r})
req = json.loads(input())
cap = req.get("params", {{}}).get("capability")
with subprocess.Popen([{str(binary)!r}], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
    print(json.dumps(req), file=child.stdin, flush=True)
    for line in child.stdout:
        reply = json.loads(line)
        if "method" not in reply:
            break
        print(line, end="", flush=True)
        print(input(), file=child.stdin, flush=True)
if mode.exists() and "result" in reply:
    action = mode.read_text()
    data = reply["result"]
    if cap == "managed.restore":
        if action == "crash" and not data["complete"]:
            sys.exit(7)
        if action == "after_publish" and data["complete"]:
            sys.exit(8)
        if action == "pause" and data["complete"]:
            mode.write_text("held")
            for _ in range(200):
                if mode.read_text() == "release":
                    break
                time.sleep(.1)
            else:
                sys.exit(9)
        if action == "corrupt" and data["complete"]:
            mode.write_text("corrupt_once")
        if action == "diverge" and data["complete"]:
            mode.write_text("diverge_once")
        if action == "drop_instance" and data["complete"]:
            mode.write_text("drop_instance_once")
    if cap == "managed.export" and action == "legacy" and "migration" in data:
        data["migration"]["supports"].remove("managed-instance-ref-v1")
    if cap == "managed.export" and action == "drop_instance_once":
        for row in data["rows"]:
            if row["kind"] == "source":
                row["source"][1].pop("instance_ref", None)
        mode.write_text("")
    if cap == "managed.export" and action == "corrupt_once":
        data["rows"][0]["item"]["name"] = "not the reviewed row"
        mode.write_text("")
    if cap == "managed.export" and action == "diverge_once":
        data["migration"]["required"].append("other-root")
        mode.write_text("")
print(json.dumps(reply))
'''


class ManagedTransfer(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.h = Host(tmp.name, "local", "standalone")
        self.addCleanup(self.h.stop)
        self.data = self.h.home / "data"
        self.project = self.h.root / "private project"
        self.project.mkdir()
        for app in OWNER:
            cli = self.h.root / ("mock-" + app)
            cli.write_text(CLIENT)
            cli.chmod(0o700)
        self.h.start()

    def install(self, app, marker=None):
        binary = BIN.with_name("agentdrome-" + app + "-managed")
        if marker is not None:
            wrapper = self.h.root / "transfer"
            wrapper.write_text(interruptible(binary, marker))
            binary = wrapper
        self.h.json("plugin", "install", binary, "--trust")

    def account(self, app, name, api=False):
        properties = {"kind": "api_key", "api_key": SECRET} if api else {"kind": "native"}
        return self.h.invoke("account.save", {"app": app, "name": name, "custody": "local",
                                              **properties}, apply=True)["id"]

    def activate(self, app, name, api=False):
        account = self.account(app, name, api)
        data = {"name": name, "model": "demo", "protocol": "native", "account_id": account, "app": app}
        if api:
            data.update(protocol="gemini" if app == "agy" else "responses", base_url="https://example.invalid")
        value = self.h.invoke("provider.save", data, apply=True)
        plan = self.h.invoke("provider.activate", {"provider_id": value["id"]}, app=app, apply=True)
        return account, value, plan

    def instance(self, app, name):
        account = self.account(app, name)
        payload = {"name": name, "account_id": account, "project": str(self.project),
                   "args": ["--model", "fixture"]}
        return self.h.invoke("instance.save", payload, app=app, apply=True)["instance"]

    def transfer(self, app, reverse=False, overwrite=False):
        cmd = command(app, reverse)
        plan = self.h.json(*cmd)
        self.assertEqual(plan["incompatible"], [])
        self.assertEqual(plan["app"], app)
        self.assertEqual(plan["source_stays_enabled"], not reverse)
        self.assertEqual(plan["unavailable_after_switch"], [])
        self.assertEqual(plan["overwrite_required"], overwrite)
        self.assertNotIn(str(self.h.root), json.dumps(plan))
        self.assertNotIn(SECRET, json.dumps(plan))
        flags = ["--overwrite"] if overwrite else []
        applied = self.h.json(*cmd, "--expect", plan["plan_sha256"], *flags, "--apply")
        self.assertEqual(applied, plan)
        routed = [b for b in self.h.json("capabilities")["bindings"]
                  if b["app"] == app and b["capability"] in plan["group"]]
        self.assertEqual({b["capability"] for b in routed}, set(plan["group"]))
        self.assertEqual({(b["plugin"], b["instance"]) for b in routed}, {(plan["to"], "")})
        return plan

    def test_both_applications_preserve_homes_named_instances_and_source_indices(self):
        h = self.h
        for app in OWNER:
            self.install(app)
            account, provider, _ = self.activate(app, "Default " + app, api=app == "agy")
            instance = self.instance(app, "Project " + app)
            default = h.json("launch", app)
            named = h.json("launch", app, "--instance", instance["id"])
            home = Path(default["home"])
            marker = home / "fake-login"
            marker.write_text(SECRET)
            base = home if app == "codex" else home / ".gemini"
            write_session(app, base, "before", int(time.time()) + 2)
            initial = h.invoke("usage.collect", app=app)
            metadata = initial["records"][0]["metadata_v2"]
            active = h.invoke("provider.selection", app=app)
            root = self.data / OWNER[app]
            before = files(root)
            plan = self.transfer(app)
            self.assertNotIn(account, json.dumps(plan))
            self.assertNotIn(instance["id"], json.dumps(plan))
            summary = plan["source_summary"]
            self.assertEqual((summary["profiles"], summary["instances"], summary["source_bindings"]), (2, 1, 2))
            self.assertEqual(h.invoke("provider.selection", app=app), active)
            self.assertEqual(h.json("launch", app), default)
            self.assertEqual(h.json("launch", app, "--instance", instance["id"]), named)
            self.assertEqual(h.invoke("instance.list", app=app)["instances"][0]["id"], instance["id"])
            self.assertEqual(files(root), before)
            write_session(app, base, "after", int(time.time()) + 4)
            page = h.invoke("usage.collect", {"cursor": initial["cursor"]}, app=app)
            self.assertEqual(len(page["records"]), 1)
            event = page["records"][0]
            self.assertEqual(event["provider"], provider["id"])
            for field in ("account_ref", "provider_revision", "source_ref"):
                self.assertEqual(event["metadata_v2"][field], metadata[field])
            self.assertEqual(marker.read_text(), SECRET)
            self.assertTrue(all(SECRET.encode() not in b for b in files(self.data / (app + "-managed")).values()))
        # Both application routes survive independently. A post-switch update
        # and its rollback backup must return with the authoritative state.
        h.stop()
        h.start()
        for app in OWNER:
            after = self.instance(app, "Added " + app)
            original = h.invoke("provider.selection", app=app)
            cleared = h.invoke("provider.deactivate", app=app, apply=True)
            selected = h.invoke("provider.selection", app=app)
            self.assertIsNone(selected["active"])
            saved = files(self.data / (app + "-managed"))
            self.transfer(app, reverse=True, overwrite=True)
            self.assertEqual(h.invoke("provider.selection", app=app), selected)
            h.invoke("provider.rollback", {"id": cleared["backup_id"]}, app=app, apply=True)
            self.assertEqual(h.invoke("provider.selection", app=app)["active"], original["active"])
            self.assertEqual(h.json("launch", app, "--instance", after["id"])["project"], str(self.project))
            self.assertEqual(files(self.data / (app + "-managed")), saved)

    def test_named_binding_requires_resolved_account_and_valid_stored_identity(self):
        h = self.h
        item = self.instance("codex", "Saved")
        root = self.data / "codex"
        catalog = root / "instances.json"
        saved, = json.loads(catalog.read_bytes())
        index = root / "transcript-bindings"
        launch = ("launch", "codex", "--instance")
        for change in [{"id": str(uuid.UUID(int=0))}, {"account_id": str(uuid.uuid4())}]:
            invalid = dict(saved, **change)
            catalog.write_text(json.dumps([invalid]))
            h.run(*launch, invalid["id"], fail=True)
            self.assertFalse(index.exists())
        # Historical catalogs could spell a UUID without hyphens. Preserve
        # compatibility at read time and write canonical references only.
        saved["id"] = uuid.UUID(item["id"]).hex.upper()
        catalog.write_text(json.dumps([saved]))
        h.json(*launch, item["id"])
        first = files(index)
        entry, = first.values()
        self.assertEqual(json.loads(entry)[1]["instance_ref"], item["id"])
        changed = self.account("codex", "New account")
        h.invoke("instance.save", {"id": item["id"], "name": "Rebound", "account_id": changed},
                 app="codex", apply=True)
        h.json(*launch, item["id"])
        both = files(index)
        self.assertTrue(first.items() <= both.items())
        claims = [json.loads(row)[1] for row in both.values()]
        self.assertEqual({r["instance_ref"] for r in claims}, {item["id"]})
        self.assertEqual({r["account_ref"] for r in claims}, {item["account_id"], changed})

    def test_named_launch_history_requires_compatible_target_after_preset_removal(self):
        h = self.h
        app = "codex"
        cmd = command(app)
        marker = h.root / "mode"
        self.install(app, marker=marker)
        item = self.instance(app, "Original preset")
        h.json("launch", app, "--account", item["account_id"])
        marker.write_text("legacy")
        before = h.json(*cmd)
        self.assertEqual(before["incompatible"], [])
        self.assertEqual(before["source_summary"]["source_bindings"], 1)
        # Reuse the existing home. Only the selection index changes.
        h.json("launch", app, "--instance", item["id"])
        stale = h.run(*cmd, "--expect", before["plan_sha256"], "--apply", fail=True)
        self.assertIn("conflict", stale.stderr)
        old_index = self.data / "codex" / "transcript-bindings"
        expected = files(old_index)
        self.assertEqual(len(expected), 2)
        named, = [json.loads(row)[1] for row in expected.values() if b'"instance_ref"' in row]
        self.assertEqual((named["instance_ref"], named["account_ref"]),
                         (item["id"], item["account_id"]))
        self.assertEqual(set(named), {"since", "account_ref", "instance_ref",
                                      "provider_ref", "provider_revision", "alias"})
        self.assertTrue(all(named[key] is None for key in ("provider_ref", "provider_revision", "alias")))
        changed = {"name": "Updated", "id": item["id"], "account_id": item["account_id"],
                   "args": ["--model", "changed"]}
        h.invoke("instance.save", changed, app=app, apply=True)
        actual = h.json("launch", app, "--instance", item["id"])
        self.assertEqual(actual["args"], changed["args"])
        h.invoke("instance.remove", {"id": item["id"]}, app=app, apply=True)
        h.run("launch", app, "--instance", item["id"], fail=True)
        h.invoke("account.remove", {"id": item["account_id"]}, apply=True)
        self.assertEqual(files(old_index), expected)
        incompatible = h.json(*cmd)
        self.assertEqual(incompatible["incompatible"], ["managed-instance-ref-v1"])
        self.assertEqual(incompatible["source_summary"]["instances"], 0)
        self.assertEqual(incompatible["source_summary"]["source_bindings"], 2)
        failed = h.run(*cmd, "--expect", incompatible["plan_sha256"], "--apply", fail=True)
        self.assertIn("Destination cannot preserve", failed.stderr)
        self.assertFalse((self.data / "codex-managed/managed-store").exists())

        # Even a target declaring support must independently reproduce all
        # history on readback. Failed publication cannot switch the owner.
        marker.write_text("drop_instance")
        plan = h.json(*cmd)
        self.assertNotIn(item["id"], json.dumps(plan))
        bindings = h.json("capabilities")["bindings"]
        bad = h.run(*cmd, "--expect", plan["plan_sha256"], "--apply", fail=True)
        self.assertIn("Destination rows differ", bad.stderr)
        self.assertEqual(h.json("capabilities")["bindings"], bindings)
        self.assertEqual(files(old_index), expected)

        def published(owner):
            store = self.data / owner / "managed-store"
            current = store / json.loads((store / "current.json").read_bytes())
            return files(current / "transcript-bindings")

        self.transfer(app, overwrite=True)
        self.assertEqual(published("codex-managed"), expected)
        # Add a selection so reverse transfer cannot simply acknowledge the
        # same snapshot already held by the original flat-layout owner.
        second = self.instance(app, "Selected after cutover")
        h.json("launch", app, "--instance", second["id"])
        newer = published("codex-managed")
        self.assertEqual(len(newer), 3)
        self.assertTrue(expected.items() <= newer.items())
        self.transfer(app, reverse=True, overwrite=True)
        self.assertEqual(published("codex"), newer)

    def test_transfer_rechecks_profile_permissions_without_changing_client_files(self):
        h = self.h
        for app in OWNER:
            self.install(app)
            self.activate(app, "Private " + app, api=app == "agy")
            original = h.json("launch", app)
            home = Path(original["home"])
            if app == "agy":
                # Only the launched home has a mode restriction. Client-created
                # subdirectories can have ordinary directory permissions.
                (home / ".gemini").chmod(0o755)
            for reverse in (False, True):
                cmd = command(app, reverse)
                plan = h.json(*cmd)
                active = h.invoke("provider.selection", app=app)
                bindings = h.json("capabilities")["bindings"]
                before = files(home)
                home.chmod(0o755)
                extra = ["--overwrite"] if reverse else []
                h.run(*cmd, "--expect", plan["plan_sha256"], *extra, "--apply", fail=True)
                h.run(*cmd, fail=True)
                self.assertEqual(home.stat().st_mode & 0o777, 0o755)
                self.assertEqual(files(home), before)
                self.assertEqual(h.json("capabilities")["bindings"], bindings)
                self.assertEqual(h.invoke("provider.selection", app=app), active)
                home.chmod(0o700)
                self.transfer(app, reverse=reverse, overwrite=reverse)
                self.assertEqual(h.json("launch", app), original)

    def test_profile_changed_after_publication_blocks_cutover_and_keeps_scan_cursor(self):
        h = self.h
        marker = h.root / "mode"
        self.install("codex", marker=marker)
        account, provider, _ = self.activate("codex", "Current")
        home = Path(h.json("launch", "codex")["home"])
        write_session("codex", home, "before", int(time.time()) + 2)
        initial = h.invoke("usage.collect", app="codex")
        cmd = command("codex")
        plan = h.json(*cmd)
        marker.write_text("pause")
        with ThreadPoolExecutor(max_workers=1) as pool:
            moving = pool.submit(h.run, *cmd, "--apply", "--expect", plan["plan_sha256"], fail=True)
            try:
                until(lambda: marker.read_text() == "held", "candidate publication")
                home.chmod(0o755)
            finally:
                marker.write_text("release")
            moving.result()
        self.assertFalse(any(b["plugin"] == "codex-managed" for b in h.json("capabilities")["bindings"]))
        home.chmod(0o700)
        h.stop()
        h.start()
        self.assertEqual(Path(h.json("launch", "codex")["home"]), home)
        self.transfer("codex", overwrite=True)
        h.json("plugin", "disable", "codex-managed", "--apply")
        write_session("codex", home, "missed", int(time.time()) + 4)
        paused = h.invoke("usage.collect", {"cursor": initial["cursor"]}, app="codex")
        self.assertEqual((paused["records"], paused["coverage"]), ([], "unavailable"))
        h.json("plugin", "enable", "codex-managed", "--apply")
        recovered = h.invoke("usage.collect", {"cursor": paused["cursor"]}, app="codex")
        row, = recovered["records"]
        self.assertEqual(row["provider"], provider["id"])
        self.assertEqual(row["metadata_v2"]["account_ref"], account)
        self.assertEqual(row["metadata_v2"]["source_ref"], initial["records"][0]["metadata_v2"]["source_ref"])
        self.transfer("codex", reverse=True, overwrite=True)
        self.assertEqual(h.invoke("usage.collect", {"cursor": recovered["cursor"]}, app="codex")["records"], [])

    def test_incomplete_managed_generation_cannot_erase_instances_on_rollback(self):
        h = self.h
        self.install("codex")
        original = self.instance("codex", "Kept in original")
        self.transfer("codex")
        added = self.instance("codex", "Added after cutover")
        store = self.data / "codex-managed" / "managed-store"
        current = store / json.loads((store / "current.json").read_bytes())
        index = current / "instances.json"
        missing = self.h.root / "omitted-index"
        bindings = h.json("capabilities")["bindings"]
        index.rename(missing)
        try:
            h.run(*command("codex", reverse=True), fail=True)
            h.invoke("instance.list", app="codex", fail=True)
            h.invoke("instance.save", {"account_id": added["account_id"], "name": "Unexpected"},
                     app="codex", apply=True, fail=True)
            self.assertFalse(index.exists())
            self.assertEqual(h.json("capabilities")["bindings"], bindings)
        finally:
            missing.rename(index)
        self.transfer("codex", reverse=True, overwrite=True)
        ids = [i["id"] for i in h.invoke("instance.list", app="codex")["instances"]]
        self.assertCountEqual(ids, [original["id"], added["id"]])

    def test_pages_interruption_independent_readback_and_restart(self):
        h = self.h
        marker = h.root / "mode"
        self.install("codex", marker=marker)
        self.instance("codex", "First")
        path = self.data / "codex/instances.json"
        first, = json.loads(path.read_text())
        path.write_text(json.dumps([dict(first, id=str(uuid.uuid4()), name=f"Item {i}") for i in range(105)]))
        cmd = command("codex")
        for fault, reason in [("crash", "plugin_protocol"), ("after_publish", "plugin_protocol"),
                              ("diverge", "Target compatibility changed"), ("corrupt", "Destination rows differ")]:
            plan = h.json(*cmd)
            self.assertEqual(plan["records"], 105)
            marker.write_text(fault)
            failed = h.run(*cmd, "--apply", "--overwrite", "--expect", plan["plan_sha256"], fail=True)
            self.assertIn(reason, failed.stderr)
            marker.write_text("")
            self.assertFalse([b for b in h.json("capabilities")["bindings"] if b["plugin"] == "codex-managed"])
            h.stop()
            h.start()
            self.assertEqual(len(h.invoke("instance.list", app="codex")["instances"]), 105)
        self.instance("codex", "After interruption")
        plan = h.json(*cmd)
        self.assertEqual((plan["records"], plan["destination_records"]), (106, 105))
        h.run(*cmd, "--apply", "--expect", plan["plan_sha256"], fail=True)
        self.transfer("codex", overwrite=True)
        self.assertEqual(len(h.invoke("instance.list", app="codex")["instances"]), 106)

    def test_interleaved_confirm_is_stale_and_original_reads_continue(self):
        h = self.h
        marker = h.root / "mode"
        self.install("codex", marker=marker)
        item = self.instance("codex", "Keep")
        request = h.json("invoke", "instance.remove", "--app", "codex", "--input", "-",
                         stdin=json.dumps({"id": item["id"]}))
        cmd = command("codex")
        plan = h.json(*cmd)
        marker.write_text("pause")
        before = h.invoke("instance.list", app="codex")
        with ThreadPoolExecutor(max_workers=2) as pool:
            moving = pool.submit(h.json, *cmd, "--apply", "--expect", plan["plan_sha256"])
            try:
                until(lambda: marker.read_text() == "held", "published candidate is awaiting readback")
                self.assertEqual(h.invoke("instance.list", app="codex"), before)
                self.assertFalse(any(b["plugin"] == "codex-managed" for b in h.json("capabilities")["bindings"]))
                writing = pool.submit(h.run, "confirm", request["operation_id"], fail=True)
                with self.assertRaises(TimeoutError):
                    writing.result(timeout=.25)
            finally:
                marker.write_text("release")
            self.assertEqual(moving.result(), plan)
            self.assertIn("conflict", writing.result().stderr)
        self.assertEqual(h.invoke("instance.list", app="codex"), before)
        # An additional round trip after new writes exercises generation
        # publication even when the old copy is already generation-backed.
        self.instance("codex", "New")
        self.transfer("codex", reverse=True, overwrite=True)
        self.instance("codex", "Later")
        self.transfer("codex", overwrite=True)
        self.assertEqual(len(h.invoke("instance.list", app="codex")["instances"]), 3)

    def test_reject_changed_target_stale_plan_and_unchecked_routes(self):
        h = self.h
        self.install("codex")
        self.instance("codex", "Bound")
        cmd = command("codex")
        for cap in ("managed.export", "managed.restore"):
            h.invoke(cap, {}, app="codex", fail=True)
        h.run(*cmd[:-2], fail=True)
        h.run(*cmd[:-1], "agy", fail=True)
        h.run(*cmd, "--apply", fail=True)
        h.run(*cmd, "--apply", "--expect", "unknown", fail=True)
        first = h.json(*cmd)
        profile = "account-" + "a" * 64
        extra = self.data / "codex-managed" / profile
        extra.mkdir(mode=0o700)
        h.run(*cmd, fail=True)
        extra.rmdir()
        linked = self.data / "codex" / profile
        linked.symlink_to(self.project)
        h.run(*cmd, fail=True)
        linked.unlink()
        linked.mkdir(mode=0o700)
        self.assertIn("conflict", h.run(*cmd, "--expect", first["plan_sha256"], "--apply", fail=True).stderr)
        linked.rmdir()
        self.project.rename(self.h.root / "old")
        self.project.mkdir()
        invalid = h.json(*cmd)
        self.assertIn("recheck-instances", invalid["incompatible"])
        h.run(*cmd, "--expect", invalid["plan_sha256"], "--apply", fail=True)
        self.project.rmdir()
        (self.h.root / "old").rename(self.project)
        self.instance("codex", "Changed")
        self.assertIn("conflict", h.run(*cmd, "--expect", first["plan_sha256"], "--apply", fail=True).stderr)
        manifest = next(p["manifest"] for p in h.json("plugin", "list") if p["manifest"]["id"] == "codex")
        manifest["id"] = "competing"
        other = h.root / "competing"
        other.write_text(probe(manifest))
        h.json("plugin", "install", other, "--trust")
        h.run(*cmd[:3], "competing", *cmd[4:], fail=True)
        self.transfer("codex")
        h.run("plugin", "bind", "instance.list", "codex", "--apply", fail=True)
        h.run("plugin", "unbind", "instance.list", "codex-managed", "--apply", fail=True)
        h.json("plugin", "disable", "codex-managed", "--apply")
        self.assertIn("unavailable", h.invoke("instance.list", app="codex", fail=True))
        self.assertEqual(h.invoke("instance.list", app="agy")["instances"], [])
        h.json("plugin", "enable", "codex-managed", "--apply")
        self.assertEqual(len(h.invoke("instance.list", app="codex")["instances"]), 2)

    def test_codex_generated_patch_moves_without_writing_client_or_disclosing_key(self):
        h = self.h
        self.install("codex")
        rpc = CodexServer(h.root)
        serve(self, rpc)
        rpc.config.update(model="old", model_provider="openai")
        (h.root / "mock-codex").write_text('''#!/usr/bin/python3
import json, pathlib, sys
assert sys.argv[1:] == ["app-server", "daemon", "version"]
print(json.dumps({"status":"running","socketPath":str(pathlib.Path(__file__).parent / "rpc.sock"),
                  "appServerVersion":"0.180.0"}))
''')
        _, _, result = self.activate("codex", "Responses", api=True)
        self.transfer("codex")
        self.assertEqual(rpc.writes, 1)
        self.assertTrue(all(SECRET.encode() not in b for b in files(self.data / "codex-managed").values()))
        h.invoke("provider.rollback", {"id": result["backup_id"]}, app="codex", apply=True)
        self.assertEqual((rpc.writes, rpc.config["model"]), (2, "old"))
        self.assertFalse(rpc.errors)


if __name__ == "__main__":
    unittest.main()

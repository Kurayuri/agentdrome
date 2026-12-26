"""Linux-only opt-in session collectors, isolated to synthetic homes and loopback."""
from contextlib import ExitStack, contextmanager
import ctypes
import json
import os
import select
import tempfile
import unittest

from extra_ingest import SOURCE, fields, pricing
from extra_usage import COUNTERS, IDS, MODELS, PRIVATE, write_lines, write_samples
from support import BIN, Host, port, until


@contextmanager
def opened_sources(samples):
    """Watch each fixture and its directory, so filtered output cannot hide a scan."""
    libc = ctypes.CDLL(None, use_errno=True)
    events = select.poll()
    watched = {}
    opened = set()
    with ExitStack() as stack:
        for app, path in samples.items():
            fd = libc.inotify_init1(os.O_CLOEXEC | os.O_NONBLOCK)
            if fd < 0:
                raise OSError(ctypes.get_errno(), "inotify_init1")
            stack.callback(os.close, fd)
            for item in (path, path.parent):
                if libc.inotify_add_watch(fd, os.fsencode(item), 0x20) < 0:  # IN_OPEN
                    raise OSError(ctypes.get_errno(), "inotify_add_watch")
            watched[fd] = app
            events.register(fd, select.POLLIN)
        yield opened
        opened.update(watched[fd] for fd, _ in events.poll(0))


class ExtraSelection(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = temp.name
        self.node = Host(self.root, "worker", "node")
        self.addCleanup(self.node.stop)
        self.node.env["AGENTDROME_SYNC_SECONDS"] = "0"
        self.samples = write_samples(self.node.root)

    def install(self, app):
        program = BIN.with_name("agentdrome-usage-" + app)
        plugin = self.node.json("plugin", "install", program, "--trust")
        self.assertFalse(plugin["enabled"])
        manifest = plugin["manifest"]
        self.assertEqual(manifest["id"], "usage-" + app)
        self.assertEqual((manifest["apps"], manifest["instances"]), ([app], ["default"]))
        self.assertEqual((manifest["requires"], manifest["permissions"]), ([], []))
        cap, = manifest["capabilities"]
        self.assertEqual((cap["id"], cap["effect"], cap["visibility"]),
                         ("usage.collect", "read", "public"))
        self.assertEqual(cap["input_schema"]["properties"]["app"]["enum"], [app])

    def history(self, host, apps):
        rows = host.invoke("telemetry.history")["records"]
        self.assertCountEqual([r["app"] for r in rows], apps)
        self.assertNotIn(PRIVATE, json.dumps(rows))
        self.assertNotIn(str(self.node.root), json.dumps(rows))
        for row in rows:
            app = row["app"]
            self.assertEqual((row["node"], row["id"], row["source"]),
                             (self.node.id, IDS[app], SOURCE[app]))
            self.assertEqual((row["model"], fields(row)), (MODELS[app], COUNTERS[app]))
            self.assertEqual(row["metadata_v2"]["source_ref"], app + ":default")
        return rows

    def test_each_binary_opens_only_its_own_source(self):
        node = self.node
        node.start()
        installed = {p["manifest"]["id"] for p in node.json("plugin", "list")}
        self.assertNotIn("extra-usage", installed)
        self.assertTrue(installed.isdisjoint("usage-" + app for app in IDS))
        for app in IDS:
            with self.subTest(app=app):
                pid = "usage-" + app
                other = "pi" if app != "pi" else "claude"
                with opened_sources(self.samples) as before:
                    self.install(app)
                    node.invoke("usage.collect", app=app, fail=True)
                    node.json("plugin", "enable", pid, "--apply")
                    node.invoke("usage.collect", {"app": other}, app=app, fail=True)
                    node.invoke("usage.collect", app=other, fail=True)
                    plan = node.invoke("telemetry.sync", app=app)
                    self.assertEqual((plan["usage_collector"], plan["quota"]), (pid, False))
                self.assertFalse(before, "installation, rejected calls and preview must not scan")
                with opened_sources(self.samples) as opened:
                    result = node.invoke("telemetry.sync", app=app, apply=True)
                    self.assertEqual(result["usage"]["records"], 1)
                self.assertEqual(opened, {app})
                checkpoint = node.invoke("telemetry.health", app=app)["usage"]["checkpoint"]
                self.assertEqual((checkpoint["source_id"], checkpoint["collector"]["id"]),
                                 (app + "_session", pid))
                cache, = (node.home / "data" / pid).glob("*.db")
                self.assertTrue(cache.name.startswith(app + "-"))
                self.assertNotIn(PRIVATE.encode(), cache.read_bytes())
                node.json("plugin", "disable", pid, "--apply")
                node.invoke("telemetry.sync", app=app, fail=True)
        self.history(node, IDS)
        self.assertFalse((node.home / "data/extra-usage").exists())

    def pair(self):
        hub = Host(self.root, "center", "hub")
        self.addCleanup(hub.stop)
        hub.env["AGENTDROME_SYNC_SECONDS"] = "0"
        address = "127.0.0.1:" + str(port())
        hub.pair(self.node)
        self.node.pair(hub, "wss://" + address)
        return hub, address

    def test_offline_delivery_survives_disable_and_hub_can_only_sync_selected_app(self):
        node = self.node
        hub, address = self.pair()
        node.start()
        self.install("pi")
        node.json("plugin", "enable", "usage-pi", "--apply")
        result = node.invoke("telemetry.sync", app="pi", apply=True)
        self.assertEqual((result["usage"]["records"], result["pending"]), (1, 1))
        original = self.history(node, ["pi"])
        self.install("gemini")
        node.json("plugin", "enable", "usage-gemini", "--apply")
        self.assertEqual(node.invoke("telemetry.sync", app="pi")["usage_collector"], "usage-pi")
        node.json("plugin", "disable", "usage-pi", "--apply")
        node.json("plugin", "uninstall", "usage-pi", "--apply")
        self.assertEqual(node.invoke("telemetry.health", app="pi")["pending"], 1)

        with opened_sources(self.samples) as before:
            hub.start("--peer-listen", address)
            until(lambda: hub.online(node), "paired loopback peer")
            until(lambda: node.invoke("telemetry.health", app="pi")["pending"] == 0,
                  "offline delivery after uninstall", seconds=45)
            self.assertEqual(self.history(hub, ["pi"]), original)
            for app in ("pi", "claude", "opencode", "grokbuild"):
                hub.invoke("telemetry.sync", app=app, target=node.id, fail=True)
            hub.invoke("usage.collect", {"app": "pi"}, app="gemini", target=node.id, fail=True)
            plan = hub.invoke("telemetry.sync", app="gemini", target=node.id)
            self.assertEqual(plan["usage_collector"], "usage-gemini")
        self.assertFalse(before, "offline delivery must not rescan")
        with opened_sources(self.samples) as opened:
            result = hub.invoke("telemetry.sync", app="gemini", target=node.id, apply=True)
            self.assertEqual(result["usage"]["records"], 1)
            until(lambda: node.invoke("telemetry.health", app="gemini")["pending"] == 0,
                  "paired collection acknowledgement", seconds=45)
        self.assertEqual(opened, {"gemini"})
        apps = ["pi", "gemini"]
        self.assertEqual(self.history(hub, apps), self.history(node, apps))

    def test_review_replacement_rollback_and_changed_counters(self):
        node = self.node
        self.pair()  # Retain one unacknowledged delivery across both switches.
        node.start()
        node.json("plugin", "install", BIN.with_name("agentdrome-extra-usage"), "--trust")
        node.json("plugin", "enable", "extra-usage", "--apply")
        pricing(node, "claude", input="1", output="2", cache_read="0.5", cache_write="3")
        first = node.invoke("telemetry.sync", app="claude", apply=True)
        self.assertEqual((first["usage"]["records"], first["pending"]), (1, 1))
        original = self.history(node, ["claude"])
        self.assertEqual(original[0]["cost_usd"], "0.0000635")
        pricing(node, "claude", input="9", output="9", cache_read="9", cache_write="9")
        self.install("claude")
        forward = ["plugin", "bind", "usage.collect", "usage-claude", "--app", "claude"]
        back = ["plugin", "bind", "usage.collect", "extra-usage", "--app", "claude"]
        for args, current, candidate in ((forward, "extra-usage", "usage-claude"),
                                         (back, "usage-claude", "extra-usage")):
            proposal = node.json(*args)["result"]
            review = proposal["review"]
            self.assertEqual(proposal["enable_on_apply"], args == forward)
            self.assertTrue(review["safe"] and review["complete"])
            self.assertFalse(review["resume"])
            self.assertNotEqual(review["previous"]["generation"], review["candidate"]["generation"])
            self.assertEqual(review["previous"]["collector"]["id"], current)
            self.assertEqual(review["candidate"]["collector"]["id"], candidate)
            for side in ("previous", "candidate"):
                self.assertEqual(review[side]["source_id"], "claude_session")
            compare = review["comparison"]
            self.assertEqual((compare["native_matches"], compare["price_differences"]), (1, 1))
            self.assertEqual(node.invoke("telemetry.sync", app="claude")["usage_collector"], current)
            self.assertEqual(node.json(*args, "--apply")["result"], proposal)
            self.assertEqual(node.invoke("telemetry.sync", app="pi")["usage_collector"], "extra-usage")
            replay = node.invoke("telemetry.sync", app="claude", apply=True)
            self.assertEqual((replay["usage"]["records"], replay["pending"]), (1, 1))
            checkpoint = node.invoke("telemetry.health", app="claude")["usage"]["checkpoint"]
            self.assertEqual(checkpoint, review["candidate"])
            again = node.invoke("telemetry.sync", app="claude", apply=True)
            self.assertEqual((again["usage"]["records"], again["pending"]), (0, 1))
            self.assertEqual(self.history(node, ["claude"]), original)

        sample = self.samples["claude"]
        changed = json.loads(sample.read_text())
        changed["message"]["usage"]["output_tokens"] = 300
        write_lines(sample, changed)
        blocked = node.json(*forward)["result"]["review"]
        self.assertFalse(blocked["safe"])
        self.assertEqual(blocked["comparison"]["conflicts"], 1)
        node.run(*forward, "--apply", fail=True)
        self.assertEqual(node.invoke("telemetry.sync", app="claude")["usage_collector"], "extra-usage")
        self.assertEqual(self.history(node, ["claude"]), original)


if __name__ == "__main__":
    unittest.main()

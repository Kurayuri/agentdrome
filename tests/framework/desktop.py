"""Only synthetic loopback data, isolated home directories and a private GTK session."""
from dataclasses import asdict, replace
from datetime import datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from support import BIN, ROOT, Host

APP = BIN.parent / "apps" / "desktop" if (BIN.parent / "web").is_dir() else ROOT / "apps" / "desktop"
PROGRAM = APP / "agentdrome-desktop"
sys.path.insert(0, str(APP))
from desktop_api import View, default_home, endpoint, refresh, summary_plugin
from desktop_labels import lines
from desktop_model import Alerts, Jobs, Peers, Report, Usage, local_day


def cli(home, *args, **env):
    return subprocess.run([PROGRAM, "--bin", BIN, *args], cwd=home, timeout=24, capture_output=True,
                          text=True, env={"HOME": str(home), "PATH": "/usr/bin:/bin",
                                          "LANG": "C.UTF-8", **env})


class Desktop(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)

    def test_headless_diagnosis_cannot_start_a_host_or_attach_the_user_session(self):
        state = str(self.home / "missing")
        result = cli(self.home, "--home", state)
        self.assertEqual(result.returncode, 2)
        self.assertIn("--once", result.stderr)
        result = cli(self.home, "--home", state, "--once")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(json.loads(result.stdout)["status"], "offline")
        self.assertFalse(Path(state).exists())
        for options in [("--notify",), ("--tray",), ("--interval", "10")]:
            self.assertEqual(cli(self.home, "--once", *options).returncode, 2)
        with patch.dict(os.environ, {"HOME": str(self.home), "XDG_STATE_HOME": state}, clear=True):
            self.assertEqual(default_home(), Path(state) / "agentdrome")
            os.environ["AGENTDROME_HOME"] = str(self.home)
            self.assertEqual(default_home(), self.home)

    def test_web_contract_matches_cli_with_real_disposable_host_and_survives_shell_exit(self):
        h = Host(self.home, "desktop-private-label", "standalone")
        self.addCleanup(h.stop)
        stamp = int(time.time())
        data = Path(h.env["CODEX_HOME"]) / "sessions"
        data.mkdir(parents=True)
        events = [
            {"type": "session_meta", "timestamp": stamp, "payload": {"id": "synthetic-session"}},
            {"type": "turn_context", "payload": {"model": "private-model"}},
            {"type": "event_msg", "timestamp": stamp, "payload": {"type": "token_count",
             "info": {"model": "private-model", "response_id": "resp_private",
                      "last_token_usage": {"input_tokens": 18, "cached_input_tokens": 3, "output_tokens": 7}}}},
        ]
        (data / "rollout-desktop.jsonl").write_text("".join(json.dumps(row) + "\n" for row in events))
        h.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
        h.start()
        result = cli(self.home, "--once", AGENTDROME_HOME=str(h.home), HTTP_PROXY="http://127.0.0.1:1")
        self.assertEqual(result.returncode, 0, result.stderr)
        view = json.loads(result.stdout)
        for private in (h.id, h.endpoint["web"], h.endpoint["cli"], "private-model", "resp_private",
                        "desktop-private-label", "synthetic-session", str(h.home)):
            self.assertNotIn(private, result.stdout + result.stderr)
        self.assertEqual(view["status"], "online")
        self.assertEqual(view["schedule"], "manual")
        usage = view["usage"]
        self.assertEqual(usage["requests"], 1)
        control = h.invoke("telemetry.summary", {"channel": "sessions", "node": h.id,
                                               "from": usage["start"], "to": usage["end"]})
        for key in set(usage) - {"start", "end"}:
            self.assertEqual(usage[key], control[key])
        h.json("collection", "pause", "--apply")
        self.assertEqual(refresh(BIN, h.home).report.schedule, "paused")
        self.assertIsNone(h.process.poll())
        h.stop()
        offline = refresh(BIN, h.home)
        self.assertIsNone(offline.port)
        self.assertIsNone(offline.report.usage)
        self.assertEqual(offline.report.status, "offline")
        h.start()
        self.assertEqual(refresh(BIN, h.home).report.status, "online")

    def test_only_literal_loopback_ui_urls_and_fixed_dashboard_pages(self):
        token = "a" * 64
        for prefix in ["https://127.0.0.1:80", "http://remote.invalid:80",
                       "http://127.0.0.1:99999", "http://127.0.0.1:80@remote.invalid:80",
                       "http://127.0.0.1:5?data=x", "http://localhost:80"]:
            with patch("desktop_api.subprocess.run") as run:
                run.return_value.stdout = f"{prefix}/#token={token}".encode()
                with self.assertRaises(ValueError):
                    endpoint(BIN, self.home)
        view = View(Report("online", 50), 1234)
        self.assertEqual(view.address("usage"), "http://127.0.0.1:1234/#usage")
        with self.assertRaises(ValueError):
            view.address("usage?token=" + token)
        with self.assertRaises(ValueError):
            View(Report("invalid", 50), 1234).address("usage")

    def test_prompt_groups_and_a_real_zero_quote_survive_the_once_projection(self):
        from extra_usage import MODELS, PRIVATE, write_lines, write_samples

        host = Host(self.home, "prompt-summary", "standalone")
        self.addCleanup(host.stop)
        session = write_samples(host.root)["grokbuild"]
        entry = json.loads(session.read_text())
        write_lines(session, {**entry, "timestamp": int(time.time())})
        host.json("plugin", "install", BIN.with_name("agentdrome-extra-usage"), "--trust")
        host.json("plugin", "enable", "extra-usage", "--apply")
        host.invoke("pricing.save", {"model": MODELS["grokbuild"], "input": "0",
                                    "output": "0", "cache_read": "0"}, apply=True)
        host.invoke("telemetry.sync", {"quota": False}, app="grokbuild", apply=True)
        host.start()
        once = cli(self.home, "--once", "--home", host.home)
        self.assertEqual(once.returncode, 0, once.stderr)
        self.assertNotIn(PRIVATE, once.stdout)
        usage = json.loads(once.stdout)["usage"]
        totals = host.invoke("telemetry.summary", {"channel": "sessions", "node": host.id,
                                                   "from": usage["start"], "to": usage["end"]})
        self.assertEqual(totals["prompt_model_groups"], 1)
        self.assertEqual(usage.get("prompt_model_groups"), totals["prompt_model_groups"])
        self.assertEqual((usage["requests"], usage["estimated_usd"], usage["unknown_requests"]),
                         (1, "0", 0))
        self.assertIn("$0", lines(refresh(BIN, host.home).report)["cost"])

    def test_partial_or_unauthorized_responses_never_retain_a_previous_report(self):
        node = {"id": "n", "online": True}
        snapshot = {"node": node, "nodes": [node], "plugins": [], "bindings": []}
        with patch("desktop_api.endpoint", return_value=(1234, "local")), patch("desktop_api._request") as api:
            api.side_effect = [snapshot, {"paused": False, "effective": {"usage": True, "quota": True}},
                               {"latest": [{"lane": "usage", "status": "failed", "error": "private data"}]}]
            view = refresh(BIN, self.home)
            self.assertEqual(view.report.status, "partial")
            self.assertEqual(view.report.jobs.failed, 1)
            self.assertIsNone(view.report.usage)
            self.assertEqual(view.report.schedule, "both")
            self.assertNotIn("private data", str(asdict(view)))
            self.assertEqual(api.call_count, 3)
            api.side_effect = [snapshot, ConnectionRefusedError()]
            interrupted = refresh(BIN, self.home)
            self.assertEqual(interrupted.report.status, "offline")
            self.assertIsNone(interrupted.report.peers)
            self.assertIsNone(interrupted.port)
        with patch("desktop_api.endpoint", return_value=(1234, "local")), \
                patch("desktop_api.http.client.HTTPConnection") as conn:
            response = conn.return_value.getresponse.return_value
            for code, state in [(401, "expired"), (302, "invalid")]:
                conn.reset_mock()
                response.status = code
                view = refresh(BIN, self.home)
                self.assertEqual(view.report.status, state)
                self.assertFalse(view.report.connected)
                self.assertIsNone(view.port)
                self.assertIsNone(view.report.usage)
                conn.assert_called_once_with("127.0.0.1", 1234, timeout=5)
                response.read.assert_not_called()

    def test_ambiguous_missing_or_nonread_summary_does_not_fall_back(self):
        cap = {"id": "telemetry.summary", "visibility": "public", "effect": "read", "version": 1,
               "input_schema": {"properties": dict.fromkeys(("node", "from", "to", "channel"))}}
        plugin = {"status": "ready", "enabled": True,
                  "manifest": {"id": "one", "protocol": 1, "capabilities": [cap]}}
        other = {**plugin, "manifest": {**plugin["manifest"], "id": "two"}}
        snapshot = {"bindings": [], "plugins": [plugin, other]}
        with self.assertRaises(ValueError):
            summary_plugin(snapshot)
        snapshot["bindings"] = [{"plugin": "two", "capability": cap["id"]}]
        self.assertEqual(summary_plugin(snapshot), ("two", True))
        with patch("desktop_api.endpoint", return_value=(1234, "temporary")), patch("desktop_api._request") as api:
            api.side_effect = [{**snapshot, "node": {"id": "example", "online": True}, "nodes": []}, {}, {}, {}]
            refresh(BIN, self.home)
            query = api.call_args.args[-1]
            self.assertEqual((query["node"], query["input"]["node"]), ("", "example"))
            self.assertEqual(query["input"]["channel"], "sessions")
            self.assertEqual(query["expected_plugin"], "two")
        other["enabled"] = False
        with self.assertRaises(ValueError):
            summary_plugin(snapshot)
        cap["effect"] = "refresh"
        snapshot["bindings"] = []
        with self.assertRaises(ValueError):
            summary_plugin(snapshot)

    def test_once_crossing_midnight_does_not_publish_the_previous_day_as_today(self):
        node = {"id": "n", "online": True}
        cap = {"id": "telemetry.summary", "visibility": "public", "effect": "read", "version": 1,
               "input_schema": {"properties": dict.fromkeys(("node", "from", "to", "channel"))}}
        plugin = {"status": "ready", "enabled": True,
                  "manifest": {"id": "one", "protocol": 1, "capabilities": [cap]}}
        snapshot = {"node": node, "nodes": [node], "plugins": [plugin], "bindings": []}
        total = dict(requests=3, input=8, output=5, cache_read=10, cache_write=11, unknown_requests=3,
                     recorded_usd="0", estimated_usd="0", cost_usd="0", unknown_token_requests=0)
        start, end = local_day(1_800_000_000)
        with patch("desktop_api.endpoint", return_value=(1234, "local")), \
                patch("desktop_api._request") as api, patch("desktop_api.time.time", side_effect=[end - 1, end]):
            api.side_effect = [snapshot, {"paused": False, "effective": {"usage": True, "quota": False}},
                               {"latest": []}, {**total, "groups": [{**total, "node": "n"}]}]
            view = refresh(BIN, self.home)
        self.assertEqual(api.call_args.args[-1]["input"],
                         {"node": "n", "channel": "sessions", "from": start, "to": end})
        self.assertEqual(view.report.status, "partial")
        self.assertIsNone(view.report.usage)
        self.assertEqual(view.report.schedule, "usage")

    def test_time_window_counts_and_partial_costs(self):
        previous = os.getenv("TZ")
        try:
            os.environ["TZ"] = "EST5EDT,M3.2.0/2,M11.1.0/2"
            time.tzset()
            for month, day, hours in ((3, 8, 23), (11, 1, 25)):
                a, b = local_day(datetime(2026, month, day, 12).timestamp())
                self.assertEqual(b - a, hours * 3600)
        finally:
            if previous is None:
                os.environ.pop("TZ", None)
            else:
                os.environ["TZ"] = previous
            time.tzset()
        total = dict(requests=3, input=8, output=5, cache_read=10, cache_write=11, unknown_requests=1,
                     recorded_usd="0.5", estimated_usd="0.000000000000000001", cost_usd="0.500000000000000001",
                     unknown_token_requests=1)
        result = {**total, "groups": [{**total, "node": "local"}]}
        usage = Usage.parse(result, "local", (1, 10))
        display = lines(Report("online", 11, usage))
        self.assertEqual(display["tokens"], "34 · 1 次未知")
        self.assertIn("< $0.000001", display["cost"])
        self.assertIn("另有 1 次未知", display["cost"])
        unavailable = Usage(1, 10, 2, 0, 0, 0, 0, 2, 2, "0", "0")
        missing = lines(Report("online", 11, unavailable))
        self.assertEqual(missing["tokens"], "未知")
        self.assertEqual(missing["sources"], "无可用计量")
        self.assertNotIn("$0", missing["cost"])
        empty = replace(unavailable, requests=0, unknown_requests=0, unknown_token_requests=0)
        self.assertNotIn("$0", lines(Report("online", 11, empty))["cost"])
        zero = replace(empty, requests=1)
        self.assertIn("$0", lines(Report("online", 11, zero))["cost"])
        older = {k: v for k, v in total.items() if k != "unknown_token_requests"}
        old = Usage.parse({**older, "groups": [{**older, "node": "local"}]}, "local", (1, 10))
        self.assertIn("覆盖未知", lines(Report("online", 11, old))["tokens"])
        for change in [{"cost_usd": "0.5"}, {"input": False}, {"requests": 4},
                       {"prompt_model_groups": 4}, {"prompt_model_groups": True},
                       {"unknown_token_requests": 0},
                       {"groups": [{**total, "node": "local", "recorded_usd": "0"}]},
                       {"groups": [{**total, "node": "elsewhere"}]}]:
            with self.assertRaises(ValueError):
                Usage.parse({**result, **change}, "local", (1, 10))

    def test_notifications_require_positive_evidence_of_recovery_to_rearm(self):
        alerts = Alerts()
        issue = Report("online", 1, jobs=Jobs(1, 0, 0, None), peers=Peers(1, 2))
        self.assertIn("采集任务", alerts.update(issue))
        self.assertIsNone(alerts.update(issue))
        offline = Report("offline", 2)
        self.assertIn("控制台", alerts.update(offline))
        self.assertIsNone(alerts.update(offline))
        self.assertIsNone(alerts.update(Report("partial", 3, jobs=Jobs(0, 1, 0, 1))))
        self.assertIsNone(alerts.update(issue))
        alerts.update(Report("online", 5, jobs=Jobs(0, 0, 0, 4), peers=Peers(2, 2)))
        self.assertIn("节点离线", alerts.update(issue))

    @unittest.skipUnless(all(shutil.which(name) for name in ("dbus-run-session", "xvfb-run", "Xvfb", "xauth")),
                         "optional integration needs D-Bus and Xvfb")
    def test_private_display_tray_menu_and_notifications(self):
        env = {
            "HOME": str(self.home), "PATH": "/usr/bin:/bin", "XDG_RUNTIME_DIR": str(self.home),
            "NO_AT_BRIDGE": "1", "GSETTINGS_BACKEND": "memory", "GIO_USE_VFS": "local",
            "GDK_BACKEND": "x11", "LANG": "C.UTF-8", "AGENTDROME_TEST_PRIVATE_DESKTOP": str(self.home),
            "TMPDIR": str(self.home),
        }
        process = subprocess.run(
            ["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
             "/usr/bin/python3", "-B", str(Path(__file__).resolve()), "--bin", str(BIN), "--private-display"],
            env=env, cwd=self.home, timeout=30, text=True, capture_output=True)
        if process.returncode == 77:
            self.skipTest("optional integration needs system PyGObject/GTK 3")
        self.assertEqual(process.returncode, 0, process.stderr + process.stdout)
        self.assertNotIn("Traceback", process.stderr + process.stdout)


@patch("time.time", return_value=1_800_000_000)
def private_display(_clock):
    # Child only. Never call Gtk, inspect a bus or launch a browser on the developer desktop.
    if os.environ.get("AGENTDROME_TEST_PRIVATE_DESKTOP") != str(Path.cwd()) or \
            os.environ.get("HOME") != str(Path.cwd()) or not os.getenv("DBUS_SESSION_BUS_ADDRESS"):
        raise SystemExit("Expected a private test session")
    try:
        from desktop_window import Desktop as Window, Gdk, Gio, GLib, Gtk
        from desktop_bus import ITEM, ITEM_PATH, MENU, MENU_PATH, NOTIFICATIONS, WATCHER, WATCHER_PATH
        from desktop_bus import V, interface
    except (ImportError, ValueError):
        raise SystemExit(77)
    assert Gtk.init_check(None)[0]
    check = unittest.TestCase()
    loop = GLib.MainContext.default()

    def until(done):
        deadline = time.monotonic() + 4
        while not done():
            loop.iteration(False)
            if time.monotonic() > deadline:
                raise AssertionError("Private GTK operation timed out")
            time.sleep(.005)

    bus = Gio.DBusConnection.new_for_address_sync(
        os.environ["DBUS_SESSION_BUS_ADDRESS"],
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None, None)
    watcher = interface(WATCHER, [("IsStatusNotifierHostRegistered", "b")],
                        [("RegisterStatusNotifierItem", ["s"], [])])
    provider = interface(NOTIFICATIONS, [], [("Notify", ["s", "u", "s", "s", "s", "as", "a{sv}", "i"], ["u"])])
    registrations, notices, opened = [], [], []

    def accept(conn, sender, path, api, method, args, invocation):
        if method == "Notify":
            notices.append(args.unpack())
            invocation.return_value(V("(u)", (len(notices),)))
        else:
            registrations.append((sender, args.unpack()[0]))
            invocation.return_value(None)

    bus.register_object(WATCHER_PATH, watcher, accept, lambda *_: V("b", True), None)
    bus.register_object("/org/freedesktop/Notifications", provider, accept, None, None)
    names = [Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.NONE, None, None)
             for name in (WATCHER, NOTIFICATIONS)]
    now = int(time.time())
    usage = Usage(*local_day(now), 701282, 88, 99, 22, 11, 2, 1, "1.25", "0.02")
    good = View(Report("online", now, usage, "both", Jobs(0, 0, 0, 1600), Peers(2, 2)), 7840)
    issue = View(Report("online", now, usage, "usage", Jobs(1, 0, 0, 1600), Peers(1, 2)), 7840)
    view = issue
    app = Window(lambda: view, interval=3600, tray=True, opener=lambda w, url, t: opened.append(url))
    until(lambda: not app.busy and app.tray.ready)
    check.assertEqual(len(notices), 0)
    check.assertEqual(registrations[0][1], ITEM_PATH)
    check.assertEqual(app.labels["requests"].get_text(), "701,282")
    check.assertEqual(app.count_label.get_text(), "请求次数")
    view = replace(issue, report=replace(issue.report, usage=replace(usage, prompt_model_groups=2)))
    app.refresh()
    until(lambda: not app.busy)
    check.assertEqual(app.count_label.get_text(), "计量总数")
    check.assertIn("2 条 Grok Build 汇总", app.groups.get_text())
    check.assertTrue(app.groups.get_visible())
    view = issue

    def invoke(path, api, method, args):
        replies = []

        def receive(conn, result):
            replies.append(result)

        bus.call(registrations[0][0], path, api, method, args, None,
                 Gio.DBusCallFlags.NONE, 3000, None, receive)
        until(lambda: replies)
        return bus.call_finish(replies[0]).unpack()

    all_props = invoke(ITEM_PATH, "org.freedesktop.DBus.Properties", "GetAll", V("(s)", (ITEM,)))[0]
    check.assertEqual(all_props["Menu"], MENU_PATH)
    check.assertEqual(all_props["Status"], "NeedsAttention")
    layout = invoke(MENU_PATH, MENU, "GetLayout", V("(iias)", (0, -1, [])))
    check.assertEqual([row[0] for row in layout[1][2]], [1, 2, 3, 4, 5])
    check.assertEqual(invoke(MENU_PATH, MENU, "GetProperty", V("(is)", (3, "label"))), ("用量与配额",))
    app.notifications.set_active(True)
    until(lambda: len(notices) == 1)
    check.assertIn("采集任务", notices[0][4])
    check.assertIn("节点离线", notices[0][4])
    check.assertNotIn("701", str([registrations, notices, layout, all_props]))
    app.refresh()
    until(lambda: not app.busy)
    check.assertFalse(app.groups.get_visible())
    check.assertEqual(len(notices), 1)
    app.dismiss()
    check.assertFalse(app.window.get_visible())
    invoke(ITEM_PATH, ITEM, "Activate", V("(ii)", (0, 0)))
    until(app.window.get_visible)
    view = good
    invoke(MENU_PATH, MENU, "Event", V("(isvu)", (3, "clicked", V("s", "ignored"), 0)))
    until(lambda: opened)
    check.assertEqual(opened, ["http://127.0.0.1:7840/#usage"])
    view = issue
    event = SimpleNamespace(keyval=Gdk.KEY_comma, state=Gdk.ModifierType.CONTROL_MASK)
    check.assertTrue(app.keyboard(app.window, event))
    until(lambda: len(notices) == 2)
    check.assertEqual(opened[-1], "http://127.0.0.1:7840/#settings")
    app.notifications.set_active(False)
    # Simulate a delayed response from yesterday. The worker can finish,
    # but its queued GTK callback cannot run until we spin the private loop.
    app.refresh()
    with patch("time.time", return_value=usage.end):
        app.tick()
        check.assertTrue(app.busy)
        check.assertEqual(app.labels["requests"].get_text(), "—")
        until(lambda: not app.busy)
        check.assertEqual(app.labels["cost"].get_text(), "—")
        check.assertEqual(app.labels["scheduled"].get_text(), "仅用量")
        today = replace(usage, start=usage.end, end=local_day(usage.end)[1], requests=12)
        view = replace(good, report=replace(good.report, usage=today, checked_at=usage.end))
        app.tick()
        until(lambda: not app.busy)
        check.assertEqual(app.labels["requests"].get_text(), "12")
        app.tick()
        check.assertFalse(app.busy)
    view = View(Report("expired", now))
    app.action("usage")
    until(lambda: not app.busy)
    check.assertEqual(len(opened), 2)
    check.assertEqual(app.labels["requests"].get_text(), "—")
    # Exercise the actual isolated launcher and its GTK/GLib signal path.
    with subprocess.Popen([PROGRAM, "--bin", BIN, "--home", "no-service", "--tray"],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as shell:
        try:
            until(lambda: len(registrations) > 1 or shell.poll() is not None)
        finally:
            shell.terminate()
            stdout, stderr = shell.communicate(timeout=6)
        check.assertEqual(shell.returncode, 0, stderr)
        check.assertNotIn("Traceback", stderr)
        check.assertEqual(stdout, "")
    app.dismiss()
    check.assertFalse(app.window.get_visible())
    Gio.bus_unown_name(names[0])
    until(lambda: app.window.get_visible() and not app.tray.ready)
    app.dismiss()
    check.assertTrue(app.closed)
    check.assertEqual(len(notices), 2)
    Gio.bus_unown_name(names[1])
    bus.close_sync(None)


if __name__ == "__main__":
    if sys.argv[1:] == ["--private-display"]:
        private_display()
    else:
        unittest.main()

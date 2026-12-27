"""Quota bindings exercised through disposable CLIs, private RPC and loopback fixtures."""
import hashlib
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import socketserver
import sqlite3
import tempfile
import threading
import unittest

from native import Rpc
from support import Host, port, until


KEY = "synthetic-balance-value"
OTHER = "synthetic-second-value"


def selector(item):
    return {key: item[key] for key in ("id", "revision")}


def catalog(host, app="codex"):
    entries = host.invoke("quota.targets", app=app)["targets"]
    assert all(item["node"] == host.id and item["app"] == app for item in entries)
    assert all(value not in json.dumps(entries) for value in (KEY, OTHER, str(host.root)))
    return {entry["id"]: entry for entry in entries}


def query(host, item):
    result = host.invoke("quota.query", selector(item), app=item["app"], apply=True)
    assert all(value not in json.dumps(result) for value in (KEY, OTHER, str(host.root)))
    assert selector(result["target_v2"]) == selector(item)
    return result


def account(host, name, key=None, app="codex", **extra):
    data = {"name": name, "app": app, "kind": "native", "custody": "local", **extra}
    if key:
        data.update({"kind": "api_key", "api_key": key})
    return host.invoke("account.save", data, apply=True)


def serve(case, server):
    thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
    thread.start()
    case.addCleanup(server.server_close)
    case.addCleanup(thread.join, 2)
    case.addCleanup(server.shutdown)


def replace(host, capability, app):
    # The replacement receives only typed references and the original
    # application and instance. No catalog or credential grant is necessary.
    program = host.root / "replacement"
    program.write_text('''#!/usr/bin/python3
import json, sys
request = json.loads(sys.stdin.readline())
if request["method"] == "manifest":
    value = {"id":"replacement","name":"fixture","version":"1.0.0","protocol":1,
        "apps":["codex","agy"],"instances":["default"],"capabilities":[
            {"id":name,"effect":"refresh","title":"test","visibility":"private"}
            for name in ["quota.balance","quota.native"]]}
else:
    args = request["params"]
    assert args["phase"] == "apply"
    assert "api_key" not in args["input"] and "base_url" not in args["input"]
    value = {"status":"ok","metrics":[{"key":"replacement","label":"fixture","percent":44}]}
print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":value}))
''')
    program.chmod(0o700)
    host.json("plugin", "install", str(program), "--trust")
    host.json("plugin", "enable", "replacement", "--apply")
    host.json("plugin", "bind", capability, "replacement", "--app", app,
              "--instance", "default", "--apply")


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        server = self.server
        authorized = self.headers.get("authorization") == "Bearer " + server.expected
        server.requests.append((self.path, authorized))
        status = server.status if authorized else 403
        if server.rebind:
            server.rebind()
            server.rebind = None
        if self.path == "/tenant/user/balance":
            payload = {"balance_infos": [{"currency": "CNY", "total_balance": "37.5"}]}
        else:
            payload = {"total_granted": 50, "total_used": 10, "total_available": 40}
        if status != 200:
            payload = {"error": KEY}
        body = json.dumps(payload).encode()
        self.send_response(status)
        if status == 302 and self.path != "/redirected":
            self.send_header("Location", "/redirected")
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Billing(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = tmp.name
        self.host = Host(tmp.name, "primary", "hub")
        self.addCleanup(self.host.stop)
        self.fixture = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        self.fixture.requests = []
        self.fixture.status = 200
        self.fixture.expected = KEY
        self.fixture.rebind = None
        serve(self, self.fixture)
        self.base = f"http://127.0.0.1:{self.fixture.server_port}/tenant/v1"

    def provider(self, acct, method="deepseek", **extra):
        data = {"app": "codex", "account_id": acct["id"], "protocol": "responses",
                "name": "Route", "model": "demo", "base_url": self.base, **extra}
        if method:
            data["balance_method"] = method
        return self.host.invoke("provider.save", data, apply=True)

    def test_explicit_method_and_failure_classification(self):
        acct = account(self.host, "first", KEY)
        missing = catalog(self.host)["account:" + acct["id"]]
        self.assertEqual(query(self.host, missing)["status"], "binding_missing")
        off = self.provider(acct, None)
        self.assertNotIn("balance_method", off)
        unsupported = catalog(self.host)["provider:" + off["id"]]
        self.assertEqual(query(self.host, unsupported)["status"], "unsupported")
        first = self.provider(acct)
        alias = self.provider(acct, name="Alternate model", model="other")
        grants = self.provider(acct, "credit_grants")
        directory = catalog(self.host)
        target = directory["provider:" + first["id"]]
        self.assertTrue(target["available"])
        self.assertNotIn("account_revision", target)
        self.assertEqual(target["pool_ref"], directory["provider:" + alias["id"]]["pool_ref"])
        grant_target = directory["provider:" + grants["id"]]
        self.assertNotEqual(target["pool_ref"], grant_target["pool_ref"])
        plan = self.host.invoke("quota.query", selector(target), app="codex")
        self.assertEqual(plan["target"], target)
        self.assertEqual(self.fixture.requests, [])
        result = query(self.host, target)
        self.assertEqual(result["status"], "ok")
        self.assertEqual(result["target_v2"]["account_ref"], acct["id"])
        self.assertEqual(result["metrics"][0]["remaining"], 37.5)
        self.assertEqual(result["metrics"][0]["unit"], "CNY")
        grants = query(self.host, grant_target)
        self.assertEqual(grants["metrics"][0]["percent"], 20)
        self.assertEqual(grants["metrics"][0]["unit"], "USD")
        self.assertEqual(self.fixture.requests, [("/tenant/user/balance", True),
                                                  ("/tenant/dashboard/billing/credit_grants", True)])
        for code, status in [(401, "auth_expired"), (429, "rate_limited"), (504, "timeout"),
                             (404, "unsupported"), (302, "upstream_error")]:
            self.fixture.status = code
            outcome = query(self.host, target)
            self.assertEqual(outcome["status"], status)
            self.assertEqual(outcome["metrics"], [])
        self.assertNotIn("/redirected", [p for p, _ in self.fixture.requests])
        self.host.invoke("provider.balance", {}, app="codex", fail=True)
        self.host.invoke("quota.balance", {}, app="codex", fail=True)

    def test_midflight_rebinding_drops_late_response(self):
        first = account(self.host, "first", KEY)
        second = account(self.host, "second", OTHER)
        p = self.provider(first)
        key = "provider:" + p["id"]
        target = catalog(self.host)[key]

        def switch():
            # Simulate an independent directory backend changing its binding
            # while a request is in flight, outside the CLI's write gate.
            db = self.host.home / "data/providers/providers.sqlite3"
            with sqlite3.connect(db) as connection:
                updated = dict(p, account_id=second["id"], revision=p["revision"] + 1)
                connection.execute("UPDATE providers SET data=? WHERE id=?",
                                   (json.dumps(updated), p["id"]))

        self.fixture.rebind = switch
        late = query(self.host, target)
        self.assertEqual(late["status"], "binding_changed")
        self.assertEqual(late["metrics"], [])
        self.assertEqual(late["target_v2"]["account_ref"], first["id"])
        self.host.invoke("quota.query", selector(target), app="codex", apply=True, fail=True)
        latest = catalog(self.host)[key]
        self.assertNotEqual(target["revision"], latest["revision"])
        self.fixture.expected = OTHER
        self.assertEqual(query(self.host, latest)["target_v2"]["account_ref"], second["id"])
        self.assertEqual(self.fixture.requests, [("/tenant/user/balance", True)] * 2)

    def test_balance_replacement_has_no_key_and_cannot_change_identity(self):
        p = self.provider(account(self.host, "first", KEY))
        key = "provider:" + p["id"]
        target = catalog(self.host)[key]
        replace(self.host, "quota.balance", "codex")
        result = query(self.host, target)
        self.assertEqual(result["target_v2"]["provider_ref"], p["id"])
        self.assertEqual(result["metrics"][0]["percent"], 44)
        self.assertEqual(self.fixture.requests, [])
        self.host.json("plugin", "disable", "replacement", "--apply")
        self.assertFalse(catalog(self.host)[key]["available"])
        self.assertEqual(self.fixture.requests, [])

    def test_hub_assignment_only_permits_balance_on_custodian(self):
        worker = Host(self.directory, "worker", "node")
        self.addCleanup(worker.stop)
        address = "127.0.0.1:" + str(port())
        self.host.pair(worker)
        worker.pair(self.host, "wss://" + address)
        acct = account(self.host, "central", KEY, custody="hub", nodes=[worker.id])
        provider = self.provider(acct)
        key = "provider:" + provider["id"]
        self.host.start("--peer-listen", address)
        worker.start()
        until(lambda: self.host.online(worker), "worker online")
        until(lambda: key in catalog(worker), "assigned catalog")
        delegated = catalog(worker)[key]
        self.assertFalse(delegated["available"])
        self.assertEqual(query(worker, delegated)["status"], "hub_only")
        self.assertEqual(self.fixture.requests, [])
        self.assertEqual(query(self.host, catalog(self.host)[key])["status"], "ok")
        self.assertEqual(self.fixture.requests, [("/tenant/user/balance", True)])
        self.assertNotIn(KEY, json.dumps(worker.invoke("provider.list")))


class LocalCodex(socketserver.UnixStreamServer):
    def __init__(self, folder, identity):
        folder.mkdir(mode=0o700, exist_ok=True)
        self.socket_path = folder / "s"
        super().__init__(str(self.socket_path), Rpc)
        self.identity = identity
        self.errors = []
        self.requests = 0
        self.change = False

    def dispatch(self, method, params):
        if method == "initialize":
            return {}
        if method == "account/read":
            assert params == {"refreshToken": False}
            return {"account": {"type": "chatgpt", "planType": "plus"},
                    "workspaceRouting": {"chatgptAccountId": self.identity}}
        if method == "account/rateLimits/read":
            self.requests += 1
            if self.change:
                self.identity = "switched"
            return {"rateLimits": {"primary": {"usedPercent": 25}}}
        raise AssertionError(method)


class Native(unittest.TestCase):
    def setUp(self):
        # Keep the Unix socket address below Linux's sockaddr_un limit.
        tmp = tempfile.TemporaryDirectory(prefix="", dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.host = Host(tmp.name, "n", "standalone")

    def test_managed_profile_never_probes_default_for_quota(self):
        current = LocalCodex(self.host.root, "default-id")
        serve(self, current)
        acct = account(self.host, "selected")
        digest = hashlib.sha256(acct["id"].encode()).hexdigest()
        home = self.host.home / "data/codex" / ("account-" + digest)
        home.parent.mkdir(mode=0o700, exist_ok=True)
        managed = LocalCodex(home, "second-id")
        serve(self, managed)
        cli = self.host.root / "mock-codex"
        cli.write_text('''#!/usr/bin/python3
import json, os, pathlib, sys
assert sys.argv[1:] == ["app-server","daemon","version"]
home = pathlib.Path(os.environ["CODEX_HOME"])
fallback = pathlib.Path(__file__).parent / "s"
sock = home / "s" if (home / "use-own").exists() else fallback
print(json.dumps({"status":"running","socketPath":str(sock)}))
''')
        cli.chmod(0o700)
        key = "account:" + acct["id"]
        unavailable = catalog(self.host)[key]
        self.assertEqual(query(self.host, unavailable)["status"], "unverified")
        (home / "use-own").touch()
        (home / "auth.json").write_text(json.dumps({"tokens": {"account_id": "mismatch"}}))
        (home / "auth.json").chmod(0o600)
        mismatched = catalog(self.host)[key]
        self.assertEqual(query(self.host, mismatched)["status"], "unverified")
        self.assertEqual((current.requests, managed.requests), (0, 0))
        (home / "auth.json").write_text(json.dumps({"tokens": {"account_id": managed.identity}}))
        directory = catalog(self.host)
        self.assertNotIn(managed.identity, json.dumps(directory))
        self.assertEqual(directory[key]["account_revision"], acct["revision"])
        self.assertNotIn("account_revision", directory["native:current"])
        self.assertNotEqual(directory[key]["pool_ref"], directory["native:current"]["pool_ref"])
        self.assertEqual(directory[key]["plan"], "plus")
        self.host.start()
        self.addCleanup(self.host.stop)
        with ThreadPoolExecutor(max_workers=4) as pool:
            for concurrent in pool.map(catalog, [self.host] * 4):
                self.assertEqual(concurrent, directory)
        self.assertEqual(query(self.host, directory[key])["metrics"][0]["percent"], 25)
        self.assertEqual((current.requests, managed.requests), (0, 1))
        managed.change = True
        changed = query(self.host, directory[key])
        self.assertEqual(changed["status"], "binding_changed")
        self.assertEqual(changed["metrics"], [])
        self.assertEqual((current.requests, managed.requests), (0, 2))
        self.assertEqual(self.host.invoke("quota.collect", app="codex", apply=True)["status"], "ok")
        self.assertEqual(current.requests, 1)

    def test_agy_keyring_and_current_login_stay_distinct(self):
        cli = self.host.root / "mock-agy"
        cli.write_text('''#!/usr/bin/python3
import pathlib, sys
args = sys.argv[1:]
if args == ["help", "login"]: print("login --status")
elif args == ["help", "usage"]: print("usage --json")
elif args == ["login", "--status"]: pass
elif args == ["usage", "--json"]:
    pathlib.Path(__file__).with_name("observed").touch()
    print('{"groups":[{"name":"weekly","buckets":[{"id":"wk","remaining_fraction":0.75}]}]}')
else: raise AssertionError(args)
''')
        cli.chmod(0o700)
        acct = account(self.host, "managed", app="agy")
        provider = self.host.invoke("provider.save", {"app": "agy", "name": "official",
            "protocol": "native", "account_id": acct["id"], "model": "example"}, apply=True)
        directory = catalog(self.host, "agy")
        selected = directory["provider:" + provider["id"]]
        self.assertEqual(selected["account_revision"], acct["revision"])
        self.assertFalse(selected["available"])
        self.assertEqual(query(self.host, selected)["status"], "unverified")
        self.assertFalse((self.host.root / "observed").exists())
        result = query(self.host, directory["native:current"])
        self.assertEqual(result["metrics"][0]["percent"], 25)
        self.assertTrue((self.host.root / "observed").exists())
        (self.host.root / "observed").unlink()
        replace(self.host, "quota.native", "agy")
        result = query(self.host, directory["native:current"])
        self.assertEqual(result["metrics"][0]["percent"], 44)
        self.assertFalse((self.host.root / "observed").exists())
        # Replacing quota.native must leave the v1 default capability alone.
        legacy = self.host.invoke("quota.collect", app="agy", apply=True)
        self.assertEqual(legacy["metrics"][0]["percent"], 25)

    def test_unavailable_preview_cannot_turn_into_a_network_request(self):
        cli = self.host.root / "mock-agy"
        cli.write_text('''#!/usr/bin/python3
import pathlib, sys
args = sys.argv[1:]
if args == ["help", "login"]: print("login --status")
elif args == ["help", "usage"]: print("usage --json")
elif args == ["login", "--status"]:
    path = pathlib.Path(__file__).with_name("checks")
    checks = int(path.read_text()) + 1 if path.exists() else 1
    path.write_text(str(checks))
    # Directory, initial preview and confirmation preview all see signed-out.
    # The login becomes available just as the apply process starts.
    sys.exit(1 if checks <= 3 else 0)
elif args == ["usage", "--json"]:
    pathlib.Path(__file__).with_name("unexpected-request").touch()
else: raise AssertionError(args)
''')
        cli.chmod(0o700)
        target = catalog(self.host, "agy")["native:current"]
        self.assertEqual(target["status"], "auth_expired")
        self.host.invoke("quota.query", selector(target), app="agy", apply=True, fail=True)
        self.assertGreaterEqual(int((self.host.root / "checks").read_text()), 4)
        self.assertFalse((self.host.root / "unexpected-request").exists())


if __name__ == "__main__":
    unittest.main()

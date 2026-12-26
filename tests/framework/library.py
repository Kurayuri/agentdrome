"""The web reader is separately approved. All transcripts in this test are synthetic."""
import json
from pathlib import Path
import tempfile
import unittest
import uuid

from support import Host, http, port, until


TEXT = "synthetic-only-私密正文 <marquee>testing</marquee>"


class LocalReader(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="reader-")
        self.addCleanup(tmp.cleanup)
        self.root = tmp.name
        self.node = Host(tmp.name, "desk", "hub")
        self.addCleanup(self.node.stop)
        profile = Path(self.node.env["CODEX_HOME"])
        profile.mkdir(mode=0o700)
        folder = profile / "sessions"
        folder.mkdir(mode=0o700)
        thread = str(uuid.uuid4())
        self.source = folder / ("rollout-" + thread + ".jsonl")
        self.source.write_text("".join(json.dumps(row) + "\n" for row in [
            {"type":"session_meta", "payload":{"id":thread}},
            {"type":"response_item", "timestamp":"2026-05-01T12:00:00Z",
             "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":TEXT}]}},
        ]))
        self.source.chmod(0o600)
        self.original = self.source.read_bytes()

    def call(self, action, access, expected=200, *, proof=None, cookie=None, **fields):
        status, headers, raw = http(self.node.base, "/api/v1/library", proof or self.node.endpoint["web"],
                                    {"action":action,"access":access,**fields},
                                    {"Cookie": cookie} if cookie else {})
        self.assertEqual(status, expected, raw[:250])
        self.assertEqual(headers["Cache-Control"], "no-store")
        self.assertNotIn(access.encode(), raw)
        return json.loads(raw)

    def request(self, access, cap="sessions.search", data=None, expected=200):
        return self.call("invoke", access, expected, capability=cap, input=data or {})

    def allow(self):
        issued = self.node.json("reader", "allow", "--minutes", "15", "--apply")["result"]
        self.assertTrue(issued["enabled"])
        access = issued["access"]
        self.assertRegex(access, "^[0-9a-f]{64}$")
        status = self.call("status", access)
        self.assertTrue(status["result"]["enabled"])
        self.assertEqual(status["expires_at"], issued["expires_at"])
        return access

    def test_console_token_device_and_generic_actions_never_confer_content_access(self):
        h = self.node
        h.run("reader", "allow", "--apply", fail=True)
        h.start()
        h.run("reader", "allow", "--node", h.id, "--apply", fail=True)
        h.run("reader", "allow", "--minutes", "61", "--apply", fail=True)
        h.run("reader", "allow", "--minutes", "0", "--apply", fail=True)
        self.assertFalse(h.json("reader", "status")["result"]["enabled"])
        preview = h.json("reader", "allow")
        self.assertEqual(preview["status"], "preview")
        self.assertNotIn("access", preview["result"])
        web = h.endpoint["web"]
        self.request(web, expected=403)
        self.assertEqual(http(h.base, "/api/v1/local", web, {"action":"allow","minutes":15})[0], 400)
        self.assertEqual(http(h.base, "/api/v1/library", None, {"action":"status","access":web})[0], 401)
        code = self.allow()
        for cap in ("sessions.search","sessions.import","sessions.export","sessions.read"):
            self.assertEqual(http(h.base, "/api/v1/invoke", web, {"app":"codex","capability":cap})[0], 403)
        self.call("invoke", code, 400, capability="sessions.search", input={}, node="another-host")
        self.request(code, "account.list", expected=403)
        self.request(code, "plugin.disable", expected=403)
        self.request(code, "sessions.search", {"query":"私密正文"})
        action = {"action":"remember","days":1,"label":"remembered"}
        _, _, raw = http(h.base, "/api/v1/local", web, action)
        confirm = {"action":"confirm","operation_id":json.loads(raw)["operation_id"]}
        _, headers, data = http(h.base, "/api/v1/local", web, confirm)
        proof = json.loads(data)["result"]["proof"]
        self.call("status", code, 403, proof=proof, cookie=headers["Set-Cookie"].split(";")[0])
        rows = self.request(code)["result"]["items"]
        self.assertEqual(len(rows), 1)
        body = self.request(code, "sessions.read", {"id":rows[0]["id"]})
        self.assertEqual(body["result"]["messages"][0]["text"], TEXT)
        for raw in [json.dumps(h.json("reader","status")), json.dumps(h.json("audit")),
                    json.dumps(h.json("capabilities"))]:
            for text in [TEXT,"synthetic-only",code,self.source.name]:
                self.assertNotIn(text, raw)

    def test_confirmation_is_bound_to_one_access_code_and_rotation_discards_it(self):
        h = self.node.start()
        access = self.allow()
        target = self.request(access)["result"]["items"][0]
        change = {"id":target["id"], "revision":target["revision"], "archived":True}
        pending = self.request(access,"sessions.archive", change)
        self.assertEqual(pending["status"], "preview")
        operation = pending["operation_id"]
        other = {"operation_id":operation}
        self.assertEqual(http(h.base, "/api/v1/confirm", h.endpoint["web"], other)[0], 403)
        h.run("confirm", operation, fail=True)
        new = self.allow()
        self.call("confirm", access, 403, **other)
        self.call("confirm", new, 409, **other)
        self.assertFalse(self.request(new)["result"]["items"][0]["archived"])
        pending = self.request(new, "sessions.archive", change)
        confirmed = self.call("confirm", new, operation_id=pending["operation_id"])
        self.assertTrue(confirmed["result"]["archived"])
        self.assertEqual(h.json("reader","revoke")["status"], "preview")
        self.assertTrue(self.request(new)["result"]["items"][0]["archived"])
        h.json("reader","revoke","--apply")
        self.call("status", new, 403)
        self.assertEqual(self.source.read_bytes(),self.original)
        self.assertTrue(h.invoke("sessions.search", app="codex")["items"][0]["archived"])

    def test_disable_reenable_and_restart_never_reinstate_a_grant(self):
        h = self.node.start()
        old = self.allow()
        h.json("plugin", "disable", "reader", "--apply")
        self.call("status",old,403)
        self.request(old,expected=403)
        h.run("reader","allow","--apply",fail=True)
        self.assertTrue(h.invoke("telemetry.summary"))
        h.json("plugin", "enable", "reader", "--apply")
        self.call("status",old,403)
        self.assertFalse(h.json("reader", "status")["result"]["enabled"])
        current = self.allow()
        h.stop()
        h.start()
        self.call("status",current,403)
        self.assertFalse(h.json("reader","status")["result"]["enabled"])

    def test_local_reader_does_not_appear_in_shared_capabilities_or_accept_remote_input(self):
        hub = self.node
        peer = Host(self.root,"peer","node")
        self.addCleanup(peer.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(peer)
        peer.pair(hub, "wss://" + address)
        hub.start("--peer-listen", address)
        peer.start()
        until(lambda:hub.online(peer),"paired devices")
        public = hub.json("capabilities","--node",peer.id)
        self.assertNotIn("sessions.search",json.dumps(public))
        hub.invoke("sessions.search",{"query":TEXT},app="codex",target=peer.id,fail=True)
        self.assertNotIn("synthetic-only",json.dumps(peer.json("audit")))


if __name__ == "__main__":
    unittest.main()

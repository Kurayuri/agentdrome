#!/usr/bin/env python3
"""Exercise transactional pricing cutovers with isolated, synthetic data only."""
import json
import tempfile
import unittest

from support import BIN, Host


def quote():
    return {"records":[{"id":"test","at":10,"app":"codex","model":"demo",
        "input":2,"output":4,"source":"test","provider":"vendor"}]}


class PricingTransfer(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = Host(tmp.name, "node", "standalone")
        self.data = self.host.home / "data"

    @staticmethod
    def transfer(src="litellm",dst="pricing"):
        return ("plugin","replace",src,dst,"--group","pricing")

    def rates(self, count):
        rows = {f"m-{i:05d}":{"input":str(i),"output":"0.05"} for i in range(count)}
        original = self.data / "litellm/rates.json"
        original.parent.mkdir(mode=0o700,parents=True,exist_ok=True)
        original.write_text(json.dumps(rows))
        return rows

    def save(self, price):
        self.host.invoke("pricing.save",{"model":"demo","input":price,"output":"2",
            "cache_read":"0"},apply=True)

    def test_stale_previews_reject_and_reverse_transfer_retains_new_writes(self):
        h = self.host
        self.save("1")
        h.json("plugin","disable","pricing","--apply")
        cmd = self.transfer()
        stale = h.json(*cmd)
        self.save("1.000000000001")
        h.run(*cmd,"--expect",stale["plan_sha256"],"--apply",fail=True)
        current = h.json(*cmd)
        self.assertEqual(current["records"],1)
        self.assertNotEqual(current["source_snapshot"],stale["source_snapshot"])
        self.assertTrue(current["source_summary"]["uses_directory"])
        self.assertFalse(current["destination_summary"]["uses_directory"])
        source = self.data / "litellm/rates.json"
        bytes_before = source.read_bytes()
        before = h.invoke("pricing.quote",quote())["records"][0]
        self.assertEqual(h.json(*cmd,"--apply","--expect",current["plan_sha256"]),current)
        self.assertEqual(h.invoke("pricing.quote",quote())["records"][0]["cost_usd"],before["cost_usd"])
        self.save("3")
        self.assertEqual(source.read_bytes(),bytes_before)
        back = self.transfer("pricing","litellm")
        plan = h.json(*back)
        self.assertTrue(plan["overwrite_required"])
        h.run(*back,"--apply",fail=True)
        self.assertEqual(h.invoke("pricing.list")["rates"]["demo"]["input"],"3")
        h.json(*back,"--apply","--overwrite","--expect",plan["plan_sha256"])
        self.assertEqual(h.invoke("pricing.list")["rates"]["demo"]["input"],"3")
        self.assertEqual(source.read_bytes(),bytes_before)
        self.assertEqual(h.json(*cmd)["source_summary"]["rate_version"],
                         plan["source_summary"]["rate_version"])
        h.invoke("pricing.export",fail=True)
        h.invoke("pricing.restore",{"page":{}},apply=True,fail=True)

    def test_compatible_directories_move_together_and_patterns_do_not_disappear(self):
        h = self.host
        h.json("plugin","install",BIN.with_name("agentdrome-price-rules"),"--trust","--allow","pricing.list")
        self.rates(105)
        h.invoke("litellm.update",{"source":"inline","models":{"m":{
            "litellm_provider":"local","input_cost_per_token":"0.000001",
            "output_cost_per_token":"0.000004"}}},apply=True)
        h.invoke("litellm.configure",{"aliases":{"demo":"m"},
            "provider_multipliers":{"vendor":"1.4"}},apply=True)
        source=self.data/"litellm"
        (source/"catalog-staged.json").write_bytes((source/"catalog.json").read_bytes())
        initial = h.invoke("litellm.catalog")
        calculated = h.invoke("pricing.quote",quote())["records"][0]
        h.json("plugin","disable","pricing","--apply")
        preview = h.json(*self.transfer())
        self.assertIn("directory-v1", preview["incompatible"])
        self.assertIn("rules-v1", preview["incompatible"])
        h.run(*self.transfer(),"--apply","--overwrite",fail=True)
        self.assertEqual(h.invoke("litellm.catalog"),initial)
        cmd = self.transfer(dst="price-rules")
        plan = h.json(*cmd)
        self.assertEqual(plan["source_summary"]["manual_rates"],105)
        self.assertEqual(plan["incompatible"], [])
        h.json(*cmd,"--apply","--expect",plan["plan_sha256"])
        self.assertEqual(h.invoke("price-rules.catalog"),initial)
        moved = h.invoke("pricing.quote",quote())["records"][0]
        self.assertEqual(calculated,moved)
        h.invoke("price-rules.configure",{"patterns":[
            {"kind":"prefix","pattern":"demo","model":"m"}]},apply=True)
        back = self.transfer("price-rules","litellm")
        self.assertIn("patterns-v1", h.json(*back)["incompatible"])
        h.run(*back,"--apply","--overwrite",fail=True)
        self.assertEqual(len(h.invoke("price-rules.catalog")["settings"]["patterns"]),1)

    def test_interrupted_restore_and_bad_readback_do_not_cut_over(self):
        h = self.host
        rows = self.rates(205)
        behavior = h.root / "behavior"
        after_commit = h.root / "after-commit"
        # Forward to the real binary. Simulate a crash after its first staged
        # page and a subsequent faulty export with an unchanged receipt.
        temp_plugin = h.root / "unstable"
        temp_plugin.write_text(f"""#!/usr/bin/env python3
from pathlib import Path
import json,sys,subprocess
request=sys.stdin.buffer.readline()
source=json.loads(request)
child=subprocess.run([{str(BIN.with_name("agentdrome-pricing"))!r}],input=request,capture_output=True,check=True)
frame=json.loads(child.stdout)
mode=Path({str(behavior)!r}).read_text()
marker=Path({str(after_commit)!r})
op=source.get("params",{{}}).get("capability")
if source["method"]=="manifest":
    frame["result"]["id"]="unstable"
elif op=="pricing.restore":
    if mode=="crash": sys.exit(23)
    if frame.get("result",{{}}).get("complete"): marker.touch()
elif op=="pricing.export" and mode=="broken" and marker.exists():
    frame["result"]["rows"][0]["value"]["input"]="99"
print(json.dumps(frame))
""")
        temp_plugin.chmod(0o700)
        behavior.write_text("crash")
        h.json("plugin","install",temp_plugin,"--trust")
        cmd=self.transfer(dst="unstable")
        h.run(*cmd,"--apply",fail=True)
        self.assertEqual(h.invoke("pricing.list")["rates"],rows)
        self.assertTrue((self.data/"unstable/transfer/head.json").exists())
        self.assertFalse((self.data/"unstable/pricing-generation.json").exists())
        self.save("2")
        behavior.write_text("broken")
        h.run(*cmd,"--apply",fail=True)
        self.assertTrue(after_commit.exists())
        self.assertTrue((self.data/"unstable/pricing-generation.json").exists())
        self.save("3")
        self.assertEqual(h.invoke("litellm.catalog")["rates"]["demo"]["input"],"3")
        behavior.write_text("ok")
        plan=h.json(*cmd)
        self.assertTrue(plan["overwrite_required"])
        h.json(*cmd,"--apply","--expect",plan["plan_sha256"],"--overwrite")
        self.assertEqual(h.invoke("pricing.list")["rates"]["demo"]["input"],"3")
        self.save("4")
        self.assertEqual(h.invoke("pricing.list")["rates"]["demo"]["input"],"4")
        self.assertEqual(json.loads((self.data/"litellm/rates.json").read_text())["demo"]["input"],"3")


if __name__ == "__main__":
    unittest.main()

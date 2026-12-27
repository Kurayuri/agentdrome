"""Observe service withdrawal and recovery through actual scoped v1 calls."""
import unittest

import lifecycle as fixture


APP, FIRST, SECOND = fixture.APP, fixture.FIRST, fixture.SECOND
SHOW, HELP, SOURCE = fixture.SHOW, fixture.HELP, fixture.SOURCE
BASE = "fixture.base"


class Dependencies(fixture.LifecycleFixture):
    def provider(self, name, *, instance=FIRST, enable=True, downstream=False):
        capability = {"id": SOURCE, "title": "Source", "effect": "read"}
        if downstream:
            capability["inject"] = [BASE]
        self.install(name, [capability], enable=enable, apps=[APP], instances=[instance],
                     requires=capability.get("inject", []))

    def served(self, *providers, instance=FIRST):
        self.state(SHOW, instance)
        before = self.starts.read_text().splitlines()
        result = self.invoke(SHOW, instance)
        expected = ["brief", *providers]
        for plugin in expected:
            self.assertEqual((result["plugin"], result["node"], result["app"], result["instance"]),
                             (plugin, self.host.id, APP, instance))
            result = result.get("child")
        self.assertIsNone(result)
        self.assertEqual(self.starts.read_text().splitlines(), before + expected)

    def waiting(self, *unresolved):
        self.state(SHOW, availability="waiting")
        deps = self.diagnose(SHOW)["dependencies"]
        self.assertEqual(deps["reason"], "missing")
        self.assertEqual([(item["capability"], item["plugin"]) for item in deps["chain"]],
                         [(SHOW, "brief"), *unresolved])
        before = self.starts.read_bytes()
        self.invoke(SHOW, failure="unavailable")
        self.assertEqual(self.starts.read_bytes(), before, "consumer started before its provider")

    def help_available(self):
        # SOURCE is optional for HELP even though both operations share a manifest.
        self.state(HELP)
        before = self.starts.read_text().splitlines()
        self.assertEqual(self.invoke(HELP)["capability"], HELP)
        self.assertEqual(self.starts.read_text().splitlines(), before + ["brief"])

    def test_consumer_recovers_in_place_when_transitive_provider_returns(self):
        self.waiting((SOURCE, None))
        self.help_available()
        self.provider("source", downstream=True)
        self.provider("desk-source", instance=SECOND)
        help_generation = self.state(HELP)
        desk_generation = self.diagnose(SHOW, SECOND)["state"]["generation"]
        generation = self.state(SHOW, availability="waiting")
        self.install("base", [{"id": BASE, "title": "Base", "effect": "read"}],
                     apps=[APP], instances=[FIRST], enable=False)
        for _ in range(2):
            self.state(SOURCE, availability="waiting")
            self.waiting((SOURCE, "source"), (BASE, None))
            self.served("desk-source", instance=SECOND)
            self.help_available()
            self.host.json("plugin", "enable", "base", "--apply")
            self.state(SOURCE)
            active = self.state(SHOW)
            self.assertGreater(active, generation)
            self.served("source", "base")
            self.help_available()
            self.host.json("plugin", "disable", "base", "--apply")
            generation = self.state(SHOW, availability="waiting")
            self.assertGreater(generation, active)
            self.assertEqual(self.state(HELP), help_generation)
            self.assertEqual(self.diagnose(SHOW, SECOND)["state"]["generation"], desk_generation)
        self.waiting((SOURCE, "source"), (BASE, None))
        self.help_available()

    def test_disabled_bound_provider_is_not_replaced_by_an_available_candidate(self):
        self.provider("source")
        self.provider("spare")
        args = fixture.scope(APP, FIRST)
        self.host.json("plugin", "bind", SOURCE, "source", *args, "--apply")
        self.served("source")
        self.host.json("plugin", "disable", "source", "--apply")
        self.state(SOURCE, availability=None)
        reasons = {c["plugin"]: c["reason"] for c in self.diagnose(SOURCE)["candidates"]}
        self.assertEqual(reasons, {"source": "disabled", "spare": "bound_elsewhere"})
        self.waiting((SOURCE, "source"))
        self.help_available()
        self.host.json("plugin", "bind", SOURCE, "spare", *args, "--apply")
        self.served("spare")
        self.host.json("plugin", "enable", "source", "--apply")
        self.served("spare")
        self.host.json("plugin", "bind", SOURCE, "source", *args, "--apply")
        self.served("source")

    def test_provider_recovery_never_overrides_explicit_consumer_disable(self):
        self.provider("source", enable=False)
        self.host.json("plugin", "bind", SHOW, "brief", *fixture.scope(APP, FIRST), "--apply")
        self.waiting((SOURCE, None))
        self.host.json("plugin", "disable", "brief", "--apply")
        self.state(SHOW, availability=None)
        self.host.json("plugin", "enable", "source", "--apply")
        self.state(SOURCE)
        self.state(SHOW, availability=None)
        before = self.starts.read_bytes()
        self.invoke(SHOW, failure="unavailable")
        self.assertEqual(self.starts.read_bytes(), before)
        self.host.json("plugin", "enable", "brief", "--apply")
        self.served("source")


if __name__ == "__main__":
    unittest.main()

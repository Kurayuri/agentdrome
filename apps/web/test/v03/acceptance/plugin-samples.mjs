// ProcessV1 probes return a result marker only. No model input, host reply or
// account data is recorded. The manifest and executable are reviewed in the UI.
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fixture } from '../plugins-fixture.mjs'

export const results = host => {
  const path = join(host.state, 'w16-executions')
  return existsSync(path) ? readFileSync(path, 'utf8').trim().split('\n') : []
}

export function reader(version = '1', id = 'w16-reader') {
  return fixture(version, id, {
    requires: ['provider.references', 'account.get', ...(version === '2-expanded' ? ['pricing.list'] : [])],
    instances: ['default', 'w16-project'],
    capabilities: [{ id: 'fixture.read', title: '核对合成插件', visibility: 'public', effect: 'read' }],
  }, `
params = request["params"]
assert request["method"] == "invoke" and params["capability"] == "fixture.read"
call = {"capability":"provider.references","input":{"account_id":"no-such-fixture-account"}}
print(json.dumps({"jsonrpc":"2.0","id":"child-1","method":"host.call","params":call}), flush=True)
reply = json.loads(input())
assert reply["id"] == "child-1"
if "result" in reply:
    assert reply["result"] == {"count":0}
    status = "allowed"
else:
    assert "error" in reply and "provider.references" not in request["resolved"]
    status = "denied"
label = "_".join([manifest["id"],manifest["version"],params["app"],params["instance"],status])
with (home/"w16-executions").open("a") as log: print(label, file=log)
# Exercise recovery from a v2 execution failure only after the new version
# has completed its callback with an explicitly granted permission.
if manifest["version"] == "2" and status == "allowed":
    raise SystemExit(1)
result = {"receipt":label}
`)
}

export function filter(version) {
  return fixture(version, 'w16-filter-' + version, {
    requires: [], permissions: ['model-content'], apps: ['codex'], instances: ['default'],
    capabilities: [{ id: 'gateway.filter.request', title: '合成请求处理器', visibility: 'private', effect: 'read' }],
  }, `
import base64
params = request["params"]
assert params["capability"] == "gateway.filter.request"
payload = params["input"]
assert payload["version"] == 1 and payload["protocol"] == "responses"
original = base64.b64decode(payload["body"])
assert original.endswith(b'}') and "store" not in json.loads(original)
body = original[:-1] + b',"store":false}'
with (home/"w16-executions").open("a") as log: print("filter_" + manifest["version"], file=log)
result = {"version":1,"body":base64.b64encode(body).decode()}
`)
}

// All clients and sample logs belong to the disposable fixture home.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { button } from './identity-fixture.mjs'
import { management } from './pairing-fixture.mjs'
import { catalog } from './plugins-fixture.mjs'
import { sources } from './operations-fixture.mjs'

export function samples(host) {
  sources(host)
  measureWithFixture(host)
}

export function measureWithFixture(host) {
  writeFileSync(join(host.home, 'agy'), `#!/usr/bin/python3
from pathlib import Path
import sys
home = Path(__file__).resolve().parent
args = sys.argv[1:]
if args == ['help','login']:
    print('login --status')
elif args == ['login','--status']:
    sys.exit(1 if (home/'signed-out').exists() else 0)
elif args == ['help','usage']:
    print('usage --json')
elif args == ['usage','--json']:
    with (home/'quota-calls').open('a') as f:
        print('usage',file=f)
    if (home/'throttled').exists():
        print('{"status":"RATE_LIMITED","message":"private-quota-error"}')
    else:
        print('{"groups":[{"name":"Weekly","buckets":[{"id":"wk","remaining_fraction":0.75}]}]}')
else:
    sys.exit(2)
`, { mode: 0o700 })
}

export function count(host, kind) {
  const path = join(host.state, 'data/telemetry/ledger.db')
  if (!existsSync(path)) return 0
  const db = new DatabaseSync(path, { readOnly: true, timeout: 2000 })
  try {
    return db.prepare('SELECT count(*) AS n FROM reported WHERE kind = ?').get(kind).n
  } finally {
    db.close()
  }
}

export async function panel(page) {
  await button(page, '管理中心').click()
  const center = management(page)
  await button(center, '用量与配额').click()
  const ui = center.getByRole('region', { name: '用量与配额', exact: true })
  await ui.getByRole('combobox', { name: '采集应用' }).waitFor()
  return ui
}

export async function selectTarget(ui, { record = true } = {}) {
  await button(ui, '核对配额目标').click()
  const target = ui.getByRole('region', { name: '指定配额目标' })
  await target.getByText('当前原生登录', { exact: true }).waitFor()
  await target.locator('summary').first().click()
  await target.getByText('目标 native:current', { exact: true }).waitFor()
  assert.match(await target.innerText(), /完整修订 [a-f0-9]{64}/)
  if (record) await target.getByRole('checkbox', { name: '选择 当前原生登录' }).check()
  return target
}

const executable = process.env.AGENTDROME_TEST_BIN || resolve(import.meta.dirname, '../../../../target/debug/agentdrome')
const collector = join(dirname(executable), 'agentdrome-usage-claude')

export function prepareOptional(host) {
  const root = join(host.home, '.claude/projects/demo')
  mkdirSync(root, { recursive: true, mode: 0o700 })
  const event = {
    type: 'assistant', timestamp: new Date().toISOString(),
    message: {
      id: 'msg_refresh', model: 'test-model', content: 'private-optional-content', stop_reason: 'end_turn',
      usage: { input_tokens: 12, output_tokens: 7, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 },
    },
  }
  writeFileSync(join(root, 'sample.jsonl'), JSON.stringify(event) + '\n', { mode: 0o600 })
  const buffer = readFileSync(collector)
  const manifest = JSON.parse(execFileSync(collector, [], {
    input: '{"jsonrpc":"2.0","method":"manifest","params":{},"id":1}\n',
    cwd: host.home, timeout: 5000, encoding: 'utf8',
    env: { HOME: host.home, AGENTDROME_HOME: host.state, PATH: '/usr/bin:/bin' },
  })).result
  assert.equal(manifest.id, 'usage-claude')
  const item = { manifest: { ...manifest, requires: manifest.requires || [] }, file: { buffer },
    sha256: createHash('sha256').update(buffer).digest('hex') }
  const index = join(host.state, 'catalog/index.json')
  if (existsSync(index)) {
    const contents = JSON.parse(readFileSync(index, 'utf8'))
    assert(!contents.plugins.some(p => p.manifest.id === manifest.id))
    const file = 'refresh-usage-claude'
    writeFileSync(join(host.state, 'catalog', file), buffer, { mode: 0o600, flag: 'wx' })
    contents.plugins.push({ manifest: item.manifest, sha256: item.sha256, file })
    writeFileSync(index, JSON.stringify(contents))
  } else {
    catalog(host, item)
  }
  return item
}

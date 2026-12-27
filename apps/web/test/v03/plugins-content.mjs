// A disposable browser-created local route, no real account or upstream.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { configureProvider } from './providers-fixture.mjs'
import { management, prepareConsole, review } from './pairing-fixture.mjs'
import { bind, fixture, inspect, mutate, open, publish, switchPane, upload } from './plugins-fixture.mjs'

const step = title => console.log('[plugin-consent] ' + title)
const key = 'synthetic-consent-test-only'

function route(host) {
  const db = new DatabaseSync(join(host.state, 'data/proxy/routes.sqlite3'), { readOnly: true })
  try {
    const rows = db.prepare('SELECT body FROM routes').all()
    assert.equal(rows.length, 1)
    return JSON.parse(rows[0].body)
  } finally {
    db.close()
  }
}

const implementation = (id, stage) => fixture('1', id, {
  requires: [], permissions: ['model-content'], instances: ['default'],
  capabilities: [{ id: 'gateway.filter.' + stage, title: 'Fixture', effect: 'read', visibility: 'private' }],
})

async function install(page, item) {
  await switchPane(page, '安装与更新')
  await upload(page, item)
  await inspect(page, item)
  await publish(page, item)
  await mutate(page, item, '启用插件')
  await bind(page, item, 'codex', 'default', item.manifest.capabilities[0].id)
  await switchPane(page, '正文访问')
}

async function consent(page, label, item, revoke = false, cancel = false) {
  const panel = management(page).getByRole('article', { name: label, exact: true })
  await button(panel, revoke ? '撤回本阶段授权' : '核准本阶段正文访问').click()
  await review(page, { expected: [item.sha256, item.manifest.id], privateText: key, cancel })
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let machine
let requests = 0
const server = createServer((_, response) => {
  requests++
  response.writeHead(503).end()
})
try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  machine = await prepareConsole(context, { role: 'standalone', name: 'Consent' })
  const { page, host } = machine
  const errors = []
  page.on('pageerror', error => errors.push(error.name))
  step('Create a synthetic local provider and enable only its Codex route')
  await configureProvider(page, {
    name: 'Consent loopback', model: 'synthetic-model', credential: key,
    endpoint: 'http://127.0.0.1:' + server.address().port + '/v1',
  })
  const original = route(host)
  const pins = () => route(host).filters?.map(row => row.digest) || []
  const request = implementation('example-transform', 'request')
  const next = implementation('example-replacement', 'request')
  const event = implementation('example-event', 'event')
  await open(page)
  await install(page, request)
  step('Binding and cancellation never grant body access')
  assert.deepEqual(pins(), [])
  await consent(page, '请求转换', request, false, true)
  assert.deepEqual(pins(), [])
  await consent(page, '请求转换', request)
  assert.deepEqual(pins(), [request.sha256])
  await install(page, event)
  await consent(page, '流式事件处理', event)
  assert.deepEqual(pins(), [request.sha256, event.sha256])

  step('Replacing one implementation needs a new consent and preserves the other stage')
  await install(page, next)
  const panel = management(page).getByRole('article', { name: '请求转换', exact: true })
  await panel.getByText(/原授权已不匹配/).waitFor()
  assert.deepEqual(pins(), [request.sha256, event.sha256])
  await consent(page, '请求转换', next)
  assert.deepEqual(pins(), [next.sha256, event.sha256])
  await consent(page, '请求转换', next, true)
  assert.deepEqual(pins(), [event.sha256])
  await consent(page, '流式事件处理', event, true)
  const current = route(host)
  assert.notEqual(current.generation, original.generation)
  assert.deepEqual({ ...current, generation: original.generation }, original)
  assert.equal(requests, 0)
  assert.deepEqual(errors, [])
  step('Passed with no upstream requests, exact route readback and independent revocations')
} finally {
  server.close()
  await machine?.close()
  await browser.close()
}

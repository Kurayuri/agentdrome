import assert from 'node:assert/strict'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'
import { arm, automation, awaitLaunch, consent, read, subscription } from './automation-fixture.mjs'

const step = label => console.log('[automation]', label)
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const context = await browser.newContext({ serviceWorkers: 'block', locale: 'zh-CN' })
let machine
try {
  machine = await subscription(context)
  const { page, host } = machine
  const errors = []
  const leaked = []
  page.on('pageerror', e => errors.push(e.name))
  page.on('request', request => {
    if (request.postData()?.includes('unreviewed private text')) leaked.push(request.method())
  })
  const pane = await automation(page)
  step('Passive readback, no model and no quota refresh')
  assert.deepEqual(read(host, 'launches'), [])
  assert.deepEqual(read(host, 'measurements'), [])
  await button(pane, '检查已有配额窗口').click()
  await pane.getByText(/无法核实窗口/).waitFor()
  await button(pane, 'lmfpd').click()
  await pane.getByLabel('报告请求模型').fill('test-a')
  await pane.getByLabel('已有指纹报告', { exact: false }).setInputFiles(join(host.home, 'report.json'))
  await button(pane, '判读已有指纹报告').click()
  await pane.getByText(/指纹不匹配.*未发起模型请求/).waitFor()
  assert.deepEqual(leaked, [])
  step('Offline report evaluation strips samples. Cancelling spends nothing.')
  await arm(page, pane, true)
  assert.deepEqual(read(host, 'launches'), [])
  assert.deepEqual(read(host, 'measurements'), [])
  await arm(page, pane)
  step('Allow one synthetic launch and check the durable result')
  await awaitLaunch(host, 'lmfpd')
  await button(pane, '刷新探测状态').click()
  await pane.getByRole('button', { name: /查看探测记录/ }).click()
  await pane.getByRole('cell').filter({ hasText: /指纹不匹配/ }).first().waitFor()
  await consent(pane).check()
  await button(pane, '按已授权计划检查一次').click()
  await review(page, { expected: ['不满足执行条件'] })
  await pane.getByText('已跳过', { exact: true }).first().waitFor()
  await button(pane, '停止后续探测').click()
  await review(page, { expected: ['保留预扣'] })
  await pane.getByText(/尚未授权/).waitFor()
  assert.deepEqual(read(host, 'launches'), ['lmfpd'])
  assert.deepEqual(read(host, 'measurements'), [])
  step('Explicit quota refresh, offline window and one synthetic Kicker launch')
  const center = management(page)
  await button(center, '用量与配额').click()
  await center.getByRole('combobox', { name: '采集应用' }).selectOption('codex')
  await button(center, '同步原生配额并入账').click()
  await review(page, { expected: ['可能联网'] })
  await automation(page)
  assert.deepEqual(read(host,'measurements'), ['quota'])
  await button(pane, '检查已有配额窗口').click()
  await pane.getByText(/可用窗口 1/).waitFor()
  await arm(page, pane)
  await awaitLaunch(host, 'kicker')
  await button(pane, '停止后续探测').click()
  await review(page)
  await pane.getByText(/尚未授权/).waitFor()
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const saved = JSON.parse(db.prepare("SELECT v FROM kv WHERE k='probes.v1'").get().v)
    for (const kind of ['kicker', 'lmfpd']) {
      assert.equal(saved.lanes[kind].plan, null)
      assert.equal(saved.lanes[kind].runs, 1)
      assert.equal(saved.lanes[kind].reserved, 10_000)
    }
    const audit = db.prepare('SELECT entry FROM audit').all()
    assert(!/unreviewed private text|private-marker/.test(JSON.stringify([audit, saved])))
  } finally { db.close() }
  assert.deepEqual(read(host, 'measurements'), ['quota'])
  assert.deepEqual(read(host, 'launches'), ['lmfpd', 'kicker'])
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await machine?.close()
  await browser.close()
}

// W03/W04. All commands go through visible browser controls. A separate
// read-only SQLite connection checks scheduler, ledger and audit evidence.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button, createHost, loginAdmin, registerAdmin, virtualAuthenticator } from './identity-fixture.mjs'
import { calls, ledger, loseReply, operation, sources, state } from './operations-fixture.mjs'

const step = message => console.log('W03/W04 · ' + message)
const center = page => page.getByRole('dialog', { name: '管理中心', exact: true })
const review = page => page.getByRole('dialog', { name: '核对管理操作', exact: true })
const interval = page => center(page).getByLabel('采集间隔（秒）', { exact: true })
const usage = page => center(page).getByLabel('读取会话用量', { exact: true })
const quota = page => center(page).getByLabel('联网查询配额', { exact: true })
const job = (page, name) => center(page).getByRole('row').filter({ hasText: name })
const done = ['preview', 'started', 'ok']

async function dimensions(dialog) {
  assert(await dialog.evaluate(element => document.documentElement.scrollWidth <= innerWidth &&
    [element, element.querySelector('.modal-body')].every(node => node.scrollWidth <= node.clientWidth + 1)),
  'Management dialog overflows horizontally')
}

async function open(page, tab = '采集计划') {
  await button(page, '管理中心').click()
  await button(center(page), tab).click()
}

async function preview(page, action = '预览采集计划') {
  await button(center(page), action).click()
  const dialog = review(page)
  await dialog.getByText('Test console', { exact: true }).waitFor()
  for (const label of ['当前', '变更后', '影响范围', '恢复方法']) {
    await dialog.getByText(label, { exact: true }).waitFor()
  }
  const text = await dialog.getByText(/^操作 ID /).innerText()
  const id = text.slice('操作 ID '.length)
  assert.match(id, /^[0-9a-f-]{36}$/)
  return id
}

async function confirm(page, revision, twice = false) {
  const submit = button(review(page), '确认执行')
  if (twice) await submit.dblclick()
  else await submit.click()
  await review(page).waitFor({ state: 'hidden' })
  await center(page).getByText('已从目标节点核对采集计划 · 修订 ' + revision, { exact: true }).waitFor()
}

async function verify(page) {
  assert(await button(review(page), '确认执行').isDisabled())
  await button(review(page), '再次验证').click()
  await button(review(page), '再次验证').waitFor({ state: 'hidden' })
  assert(await button(review(page), '确认执行').isEnabled())
}

async function lookup(page, id, status) {
  const dialog = center(page)
  await dialog.getByLabel('操作 ID', { exact: true }).fill(id)
  await button(dialog, '查询操作').click()
  await dialog.getByText('操作 ID · ' + id, { exact: true }).waitFor()
  await dialog.getByText(status, { exact: true }).waitFor()
}

async function cancelled(page, host) {
  step('Check mobile layout, input bounds and cancellation before any collection')
  const panel = center(page)
  await page.setViewportSize({ width: 360, height: 800 })
  await open(page)
  await panel.getByText('当前生效 · 仅手动同步').waitFor()
  await button(panel, '刷新计划').click()
  await button(panel, '查看执行历史').click()
  await panel.getByText('暂无任务记录').waitFor()
  await button(panel, '查看最近状态').click()
  await dimensions(panel)
  const submit = button(panel, '预览采集计划')
  assert(await submit.isDisabled())
  await usage(page).check()
  for (const seconds of ['9', '86401', '10.5', '']) {
    await interval(page).fill(seconds)
    assert(await submit.isDisabled())
  }
  await interval(page).fill('3600')
  const id = await preview(page)
  await dimensions(review(page))
  operation(host, id, 'preview', ['preview'])
  await button(review(page), '取消预演').click()
  await panel.getByText('预演已取消，未执行变更。').waitFor()
  operation(host, id, 'cancelled', ['preview', 'cancelled'])

  step('Lose preview response, then cancel the pending operation from history')
  await usage(page).check()
  await interval(page).fill('3600')
  await loseReply(page, host, 'preview', async () => {
    await submit.click()
    await panel.getByRole('alert').filter({ hasText: /无法连接节点/ }).waitFor()
  })
  await button(panel, '操作记录').click()
  const pending = panel.getByRole('row').filter({ hasText: '等待确认' })
  await button(pending, '查看详情').click()
  const orphan = state(host).operations.at(-1).id
  await panel.getByText('操作 ID · ' + orphan).waitFor()
  await dimensions(panel)
  await button(panel, '取消预演').click()
  await panel.getByText('已取消', { exact: true }).waitFor()
  operation(host, orphan, 'cancelled', ['preview', 'cancelled'])
  assert(!state(host).schedule)
  assert.deepEqual(state(host).jobs, [])
  assert.equal(calls(host), 0)
  await page.setViewportSize({ width: 1366, height: 900 })
  await button(panel, '采集计划').click()
}

async function applyUsage(page, host) {
  step('Double-click confirm and check real usage ledger, timestamps and scheduling')
  await usage(page).check()
  await interval(page).fill('3600')
  const id = await preview(page)
  assert.equal(operation(host, id, 'preview').action, 'collection.schedule')
  await confirm(page, 1, true)
  operation(host, id, 'succeeded', done)
  assert.deepEqual(state(host).schedule, {
    revision: 1, paused: false, saved: { usage: true, quota: false, seconds: 3600 },
  })
  await center(page).getByText('当前生效 · 本机用量 · 每 3,600 秒').waitFor()
  const row = job(page, 'Codex · 用量')
  await row.getByText('成功', { exact: true }).waitFor()
  for (const index of [3, 4]) assert.notEqual(await row.getByRole('cell').nth(index).innerText(), '—')
  assert.equal(calls(host), 0)
  assert(state(host).jobs.every(item => item.lane === 'usage'))
  const entry = ledger(host, 'usage', 'codex')
  assert.deepEqual([entry.input, entry.cache_read, entry.output], [17, 3, 4])
  await dimensions(center(page))
  return id
}

async function conflict(page, host) {
  step('Reject an out-of-date preview after another tab saves a newer revision')
  const id = await previewInterval(page, '7200')
  const newTab = page.waitForEvent('popup')
  await page.evaluate(() => { window.open(location.href, '_blank') })
  const other = await newTab
  try {
    await open(other)
    await previewInterval(other, '1800')
    await confirm(other, 2)
  } finally {
    await other.close()
  }
  await page.bringToFront()
  await button(review(page), '确认执行').click()
  await center(page).getByRole('alert').filter({ hasText: id }).waitFor()
  const stale = operation(host, id, 'failed')
  assert.equal(stale.error, 'conflict')
  assert.equal(state(host).schedule.revision, 2)
  const panel = center(page)
  await button(panel, '操作记录').click()
  await panel.getByLabel('操作 ID', { exact: true }).fill('invalid')
  await button(panel, '查询操作').click()
  await panel.getByText('请输入完整的操作 ID。').waitFor()
  await lookup(page, id, '执行失败')
  await button(panel, '核对当前采集计划').click()
  await panel.getByText('当前生效 · 本机用量 · 每 1,800 秒').waitFor()
  await button(panel, '采集计划').click()
}

async function previewInterval(page, seconds) {
  await interval(page).fill(seconds)
  return preview(page)
}

async function disconnected(page, host) {
  step('Lose a successful pause response, read by ID and resume without replay')
  const panel = center(page)
  const id = await preview(page, '暂停采集')
  await loseReply(page, host, 'confirm', async () => {
    await button(review(page), '确认执行').click()
    await panel.getByRole('alert').filter({ hasText: '结果未知' }).filter({ hasText: id }).waitFor()
  })
  operation(host, id, 'succeeded', done)
  assert(state(host).schedule.paused)
  await button(panel, '操作记录').click()
  await lookup(page, id, '已完成')
  await button(panel, '核对当前采集计划').click()
  await panel.getByText('当前生效 · 已暂停').waitFor()
  await button(panel, '采集计划').click()
  await preview(page, '恢复采集')
  await confirm(page, 4)
  assert(!state(host).schedule.paused)
  assert.equal(calls(host), 0)
}

async function applyQuota(page, host) {
  step('Require WebAuthn and separate consent, then observe success and provider backoff')
  const panel = center(page)
  await quota(page).check()
  const id = await preview(page)
  assert.equal(operation(host, id, 'preview').action, 'collection.quota')
  await verify(page)
  assert.equal(calls(host), 0)
  assert.equal(state(host).schedule.revision, 4)
  await confirm(page, 5)
  await job(page, 'Antigravity · 配额').getByText('成功', { exact: true }).waitFor()
  await job(page, 'Codex · 配额').getByText(/配额不可用/).waitFor()
  await job(page, 'Codex · 配额').getByText(/退避至/).waitFor()
  assert.equal(calls(host), 1)
  ledger(host, 'quota', 'agy')
  operation(host, id, 'succeeded', done)
  await button(panel, '查看执行历史').click()
  await panel.getByText('结束时间', { exact: true }).waitFor()
  await job(page, 'Antigravity · 配额').getByText('成功', { exact: true }).waitFor()
  await button(panel, '查看最近状态').click()
  await preview(page, '暂停采集')
  await confirm(page, 6)
  assert(state(host).schedule.paused)
}

async function restart(page, host, saved) {
  step('Restart while a preview is open, log back in and inspect both old results')
  const pending = await preview(page, '恢复采集')
  assert.equal(operation(host, pending, 'preview').action, 'collection.resume_quota')
  await host.restart()
  await loginAdmin(page, host)
  await open(page, '操作记录')
  await lookup(page, pending, '预演过期')
  assert.equal(await button(center(page), '取消预演').count(), 0)
  await lookup(page, saved, '已完成')
  await button(center(page), '查看最近操作').click()
  await center(page).getByText(/最近 100 项/).waitFor()
  await button(center(page), '采集计划').click()
  await center(page).getByText('当前生效 · 已暂停').waitFor()
  assert.equal(state(host).schedule.revision, 6)
  const resume = await preview(page, '恢复采集')
  await verify(page)
  await confirm(page, 7)
  operation(host, resume, 'succeeded', done)
  assert(!state(host).schedule.paused)
  assert.equal(calls(host), 1)
  const checks = state(host).audit.filter(row => row.capability === 'identity.reauthenticate' && row.status === 'ok')
  assert.equal(checks.length, 2)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let host
try {
  host = await createHost()
  sources(host)
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  context.setDefaultTimeout(12_000)
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  const writes = []
  context.on('request', request => {
    if (request.url() !== host.origin + '/api/v1/management') return
    const { type, id } = request.postDataJSON().command
    if (['cancel', 'confirm'].includes(type)) writes.push(type + ':' + id)
  })
  const page = await context.newPage()
  await virtualAuthenticator(page)
  await registerAdmin(page, host)
  await cancelled(page, host)
  const saved = await applyUsage(page, host)
  await conflict(page, host)
  await disconnected(page, host)
  await applyQuota(page, host)
  await restart(page, host, saved)
  assert.equal(writes.length, new Set(writes).size, 'The browser replayed a write')
  assert.deepEqual(errors, [])
  step('Passed with independent journal, audit, ledger and provider checks')
} finally {
  await browser.close()
  await host?.close()
}

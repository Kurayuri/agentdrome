// An existing signed-in *synthetic* default subscription. No CLI or API
// drives the plans, approvals, readbacks or accounting assertions.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { button, createHost } from './identity-fixture.mjs'
import { attachConsole, management, review } from './pairing-fixture.mjs'

export async function subscription(context, role = 'standalone') {
  const env = {}
  const name = 'Test allowance'
  const host = await createHost({ role, name, env, startImmediately: false })
  let stop
  try {
    stop = await prepareSubscription(host, env)
    await host.start()
    const node = await attachConsole(context, { host, name })
    return { ...node, async close() {
      try { await host.stop(); await stop() } finally { await node.close() }
    } }
  } catch (error) {
    try { await stop?.() } finally { await host.close() }
    throw error
  }
}

export async function prepareSubscription(host, env) {
  env.PROBE_PRIVATE = 'private-marker'
  env.AGENTDROME_CODEX_BIN = join(host.home, 'mock-codex')
  env.AGENTDROME_LMFPD_BIN = join(host.home, 'mock-lmfpd')
  env.CODEX_HOME = join(host.home, '.codex')
  const server = spawn('/usr/bin/python3', ['-B', resolve(import.meta.dirname,
    '../../../../tests/framework/v03/probe_fixture.py'), host.home], {
    cwd: host.home, env: { HOME: host.home, PATH: '/usr/bin:/bin' }, stdio: ['pipe', 'pipe', 'inherit'],
  })
  const exit = once(server, 'exit')
  async function stop() {
    server.stdin.end()
    const [code] = await exit
    assert.equal(code, 0)
  }
  try {
    const [marker] = await Promise.race([once(server.stdout, 'data'), exit])
    assert.equal(String(marker).trim(), 'ready')
    return stop
  } catch (error) {
    await stop()
    throw error
  }
}

export function read(host, file) {
  const path = join(host.home, file)
  return existsSync(path) ? readFileSync(path, 'utf8').trim().split('\n') : []
}

export async function awaitLaunch(host, kind) {
  const end = Date.now() + 24_000
  while (Date.now() < end) {
    if (read(host, 'launches').includes(kind)) return
    await delay(250)
  }
  throw new Error('Approved synthetic check did not run')
}

export async function automation(page) {
  const center = management(page)
  if (!await center.isVisible()) await button(page, '管理中心').click()
  await button(center, '检测与通知').click()
  const pane = center.getByRole('region', { name: '模型探测', exact: true })
  await button(pane, 'lmfpd').waitFor()
  return pane
}

export const consent = pane => pane.getByRole('checkbox', { name: /我允许该节点/ })

export async function arm(page, pane, cancel = false, maxRuns = 1) {
  await pane.getByLabel('探测模型', { exact: true }).fill('test-a')
  await pane.getByLabel('最短间隔（秒）', { exact: true }).fill('60')
  await pane.getByLabel('每日最多次数', { exact: true }).fill(String(maxRuns))
  const submit = button(pane, '预演定时探测')
  assert(await submit.isDisabled())
  await consent(pane).check()
  await submit.click()
  await review(page, { cancel, expected: ['test-a', 'UTC', '10000', '预扣'], privateText: 'private-marker' })
  if (!cancel) await pane.getByText(/已授权 test-a/).waitFor()
}

// Intercept only the browser's desktop notification adapter. No grant
// exists until the administrator opts in with a real user gesture.
export async function desktop(context) {
  const alerts = []
  context.on('console', msg => {
    if (msg.text().startsWith('desktop:')) alerts.push(msg.text())
  })
  await context.addInitScript(() => {
    window.Notification = class {
      static permission = 'default'
      static requestPermission() {
        if (!navigator.userActivation.isActive) throw new Error('No user gesture')
        this.permission = 'granted'
        console.log('desktop:granted')
        return Promise.resolve(this.permission)
      }
      constructor(title) { console.log('desktop:' + title) }
    }
  })
  return alerts
}

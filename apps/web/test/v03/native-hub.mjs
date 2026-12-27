// Supplemental B05 browser test. Keep this separate from release acceptance:
// only the check and install actions need a test build with a private CA.
import assert from 'node:assert/strict'
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, peerCard, prepareConsole, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'
import { openCatalog } from './acceptance/accounts-fixture.mjs'
import { mirror, runIsolated } from './native-hub-fixture.mjs'

const step = message => console.log('B05 · ' + message)

async function inspect(page, name) {
  await switchTarget(page, name)
  const panel = await openCatalog(page, '原生客户端')
  await panel.getByLabel('目标应用').selectOption('agy')
  const hub = panel.getByRole('region', { name: 'SSH Hub 版本' })
  await button(hub, '核验本机安装').click()
  return hub
}

async function network(target, enabled) {
  await openPairing(target.page)
  await selectPermission(target.page, 'native.network:agy', enabled)
  await button(management(target.page), '预览委托变更').click()
  await review(target.page, { expected: ['native.inspect:agy', 'native.install:agy'] })
  await closeManagement(target.page)
}

async function exercise(hub, target, fixture) {
  const { page } = hub
  const { host, name } = target
  const [first, second] = fixture.releases
  const state = join(host.state, 'data/antigravity')
  const programs = join(host.home, '.antigravity-hub-server/bin')
  const selection = join(state, 'hub-selection.json')
  const cached = join(state, 'hub-candidate.json')
  const read = file => JSON.parse(readFileSync(file, 'utf8'))
  const checked = ['index', 'metadata']
  const installed = [...checked, 'download']
  const expectCalls = expected => {
    assert.deepEqual(fixture.errors, [])
    assert.deepEqual(fixture.calls.splice(0), expected)
  }
  function verifyFile(pin, release) {
    assert.equal(pin.receipt.version, release.version)
    assert.equal(pin.receipt.generation, release.metadata.generation)
    assert.equal(pin.sha256, release.sha256)
    const binary = join(programs, pin.folder, 'language_server')
    assert.equal(statSync(binary).mode & 0o777, 0o700)
    assert(readFileSync(binary).equals(release.bytes))
  }
  async function selected(release, previous) {
    await view.getByText('下次启动 · ' + release.version + ' · 摘要已核实').waitFor()
    await view.getByText('SHA-256 · ' + release.sha256).waitFor()
    const pins = read(selection)
    const folders = [pins.current, pins.previous].filter(Boolean).map(pin => pin.folder).sort()
    assert.deepEqual(readdirSync(programs).sort(), folders)
    verifyFile(pins.current, release)
    if (previous) {
      await view.getByText('上一版本 ' + previous.version).waitFor()
      verifyFile(pins.previous, previous)
    } else {
      assert.equal(pins.previous, null)
    }
    assert.equal(await button(view, '预演回退版本').isEnabled(), !!previous)
  }
  async function check(release) {
    await button(view, '预演联网检查').click()
    await review(page, { expected: [name, 'native.network'], privateText: host.home })
    await view.getByText('稳定版候选 ' + release.version, { exact: false }).waitFor()
    assert.equal(read(cached).crc32c, release.metadata.crc32c)
    expectCalls(checked)
  }
  async function install(release, previous) {
    await button(view, '预演安装稳定版').click()
    await review(page, { expected: [name, 'native.install', release.version], privateText: host.home })
    await selected(release, previous)
    expectCalls(installed)
  }
  await pairConsoles(hub, target, [
    'native.read:agy:default', 'native.inspect:agy', 'native.network:agy', 'native.install:agy',
  ])
  step('Verify a clean target and cancel the network preview without a request')
  let view = await inspect(page, name)
  await view.getByText(/未知 · 未安装/).waitFor()
  await button(view, '预演联网检查').click()
  await review(page, { cancel: true, expected: [name, 'native.network'] })
  assert(!existsSync(cached) && !existsSync(selection))
  expectCalls([])
  step('Check and install the first stable object via the private HTTPS mirror')
  await check(first)
  await button(view, '预演安装稳定版').click()
  await review(page, { cancel: true, expected: [name, 'native.install'] })
  assert(!existsSync(selection))
  expectCalls([])
  await install(first)
  step('Reject a changed release after preview, without downloading or changing the selected version')
  fixture.offer(1)
  await check(second)
  await button(view, '预演安装稳定版').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  fixture.offer(0)
  await review(page, { expected: [name, 'native.install', second.version] })
  // A failed plugin write is conservatively classified as unknown. Do
  // not retry it. Explicitly read the current selection from the target.
  await management(page).getByText(/结果未知|操作未完成/).waitFor()
  await button(view, '收起安装信息').click()
  await button(view, '核验本机安装').click()
  await selected(first)
  expectCalls(checked)
  step('Withdraw network access after preview, leaving only local installation management')
  fixture.offer(1)
  await button(view, '预演安装稳定版').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await network(target, false)
  await page.bringToFront()
  await review(page, { expected: [name, 'native.install', second.version] })
  await management(page).locator('.notice').filter({ hasText: /操作 ID|操作记录/ }).waitFor()
  await view.getByRole('button', { name: '预演安装稳定版', disabled: true }).waitFor()
  assert(await button(view, '预演联网检查').isDisabled())
  await selected(first)
  expectCalls([])
  step('Regrant, reapprove the second object and verify both immutable binaries on the target')
  await network(target, true)
  await page.bringToFront()
  await button(management(page), '重新核对').click()
  await install(second, first)
  await network(target, false)

  step('Restart with the stock v1 plugin, no mirror or fixture CA, and verify the selected program')
  await switchTarget(page, hub.name)
  await openPairing(page)
  await host.stop()
  fixture.close()
  delete fixture.env.SSL_CERT_FILE
  delete fixture.env.HTTPS_PROXY
  delete fixture.env.NO_PROXY
  fixture.env.AGENTDROME_PLUGIN_DIR = process.env.AGENTDROME_TEST_PLUGINS
  await host.start()
  await peerCard(page, name).getByText('在线', { exact: true }).waitFor()
  await closeManagement(page)
  view = await inspect(page, name)
  await selected(second, first)
  assert(await button(view, '预演联网检查').isDisabled())
  assert(await button(view, '预演安装稳定版').isDisabled())
  step('Roll back through the stock v1 plugin and verify the previous program and retained files')
  await button(view, '预演回退版本').click()
  await review(page, { expected: [name, 'native.install', first.version, second.version], privateText: host.home })
  await selected(first, second)
  expectCalls([])
}

async function run() {
  const fixture = await mirror()
  const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
  let hub, target
  try {
    const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
    const errors = []
    context.on('weberror', error => errors.push(error.error().name))
    hub = await prepareConsole(context, {
      role: 'hub', name: 'B05 Center', env: { AGENTDROME_PLUGIN_DIR: process.env.AGENTDROME_TEST_PLUGINS },
    })
    target = await prepareConsole(context, { name: 'B05 Node', env: fixture.env })
    await exercise(hub, target, fixture)
    assert.deepEqual(errors, [])
    step('PASS')
  } catch (failure) {
    console.error('Mirror requests and errors', fixture.calls, fixture.errors)
    if (hub) console.error('Visible notices', await management(hub.page).locator('.notice').allInnerTexts().catch(() => []))
    throw failure
  } finally {
    await Promise.allSettled([target?.close(), hub?.close()])
    await browser.close()
    fixture.close()
  }
}

if (process.argv[2] === '--isolated') await run()
else runIsolated(import.meta.filename)

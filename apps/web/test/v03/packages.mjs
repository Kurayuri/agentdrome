// K02/K03. All publication, grant and lifecycle changes use the administrator
// browser. Synthetic fixtures supply offline media, faults and read-only checks.
import assert from 'node:assert/strict'
import { appendFileSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { management, prepareConsole, review } from './pairing-fixture.mjs'
import { open, registry, switchPane } from './plugins-fixture.mjs'
import { example, invalid, staged } from './packages-media.mjs'
import { active, approval, folder, inspect, install, marker, toggle, upload, uploaded } from './packages-ui.mjs'
import { upgrade } from './packages-upgrade.mjs'
import { legacy, remote } from './packages-remote.mjs'
import { coexist } from './packages-coexist.mjs'

const env = { AGENTDROME_NODE_BIN: process.execPath }
const step = message => console.log('[packages]', message)

async function preview({ page, host }) {
  const panel = management(page)
  const names = invalid(host)
  const cordis = staged(host, 'server-brief', 'cordis-minimal')
  const stale = staged(host, 'stale-brief', 'cordis-minimal')
  await open(page, '目录包')
  step('Reject traversal, links, duplicate and reserved components, and changed resources')
  for (const name of names) {
    const source = folder(page, name)
    await button(source, '核对目录包').click()
    await source.getByRole('alert').waitFor()
    assert.equal(await button(source, '预演整包安装').count(), 0)
    assert.deepEqual(registry(host).packages || {}, {})
  }

  step('Refuse a staged directory changed between preview and confirmation')
  const changed = await inspect(page, stale, folder(page, 'stale-brief'))
  await button(changed, '预演整包安装').click()
  await approval(page).waitFor()
  appendFileSync(join(stale.root, 'manifest.json'), '\n')
  await review(page, { expected: [stale.sha256] })
  await panel.getByText(/操作未完成/).waitFor()
  assert.deepEqual(registry(host).packages || {}, {})
  const source = await inspect(page, cordis, folder(page, 'server-brief'))
  await install(page, host, cordis, source)
  await toggle(page, host, cordis, cordis.manifest.components[0], true)
  await switchPane(page, '目录包')
  await marker(page, cordis).waitFor()

  step('Cancel an upload, then transfer a real multi-chunk Rust package')
  const rust = example('rust-quota')
  assert(rust.size > 256 * 1024)
  await upload(page, rust, true)
  assert.equal(await uploaded(page, rust).count(), 0)
  await upload(page, rust)
  await switchPane(page, '安装与更新')
  await panel.getByLabel('选择 v1 程序').waitFor()
  assert.equal(await button(panel, '核对并信任程序').count(), 0)
  assert.equal(await panel.getByText(rust.transport, { exact: false }).count(), 0)
  await switchPane(page, '目录包')
  await inspect(page, rust)
  await button(uploaded(page, rust), '预演整包安装').click()
  await review(page, { cancel: true, expected: [rust.sha256] })
  assert(!registry(host).packages[rust.manifest.id])
  await button(uploaded(page, rust), '删除暂存').click()
  await review(page, { expected: [rust.transport] })
  await uploaded(page, rust).waitFor({ state: 'hidden' })
  await upload(page, rust)
  step('Review a 360px-wide dark layout, install and activate independently')
  await page.setViewportSize({ width: 360, height: 800 })
  await page.emulateMedia({ colorScheme: 'dark' })
  const chosen = await inspect(page, rust)
  assert(await panel.evaluate(node =>
    [node, ...node.querySelectorAll('.management-body, .pkg-catalog, .pkg-report, .pkg-diff, .pkg-group')]
      .every(el => el.scrollWidth <= el.clientWidth + 1)), 'Package report exceeds the mobile dialog')
  await install(page, host, rust, chosen)
  await toggle(page, host, rust, rust.manifest.components[0], true)
  assert(!active(host, cordis).disabled.includes(cordis.manifest.components[0].manifest.id))
}

const suites = { install: preview, upgrade, remote, coexist }
if (process.env.AGENTDROME_TEST_LEGACY) suites.legacy = legacy
const only = process.argv[2]?.match(/^--only=([a-z]+)$/)?.[1]
assert(process.argv.length === 2 || (process.argv.length === 3 && Object.hasOwn(suites, only)), 'Unknown package suite')
async function run(browser, name) {
  // Playwright's worker blocker injects code into the opaque package frame.
  // Use a fresh profile for each suite and reject any worker registration.
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: name === 'coexist' ? 'allow' : 'block' })
  const errors = []
  context.on('serviceworker', () => errors.push('Unexpected service worker'))
  context.on('weberror', error => errors.push(error.error().name))
  await context.route('**/*', route => {
    if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(route.request().url()).hostname)) return route.continue()
    errors.push('Unexpected external request')
    return route.abort()
  })
  try {
    const host = await prepareConsole(context, { name: 'Packages ' + name,
      role: ['remote', 'coexist'].includes(name) ? 'hub' : 'standalone', env,
      bin: name === 'legacy' ? process.env.AGENTDROME_TEST_LEGACY : undefined })
    try {
      await suites[name](host, context, env)
    } finally {
      await host.close()
    }
    assert.deepEqual(errors, [])
  } finally {
    await context.close()
  }
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
try {
  for (const name of only ? [only] : Object.keys(suites)) await run(browser, name)
  step('PASS')
} finally {
  await browser.close()
}

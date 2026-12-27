// Exercise both optional processes via Web upload, separate executable review,
// explicit dependency grant, publication and enablement. No online refresh.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { install } from './handoff-fixture.mjs'
import { prepareConsole } from './pairing-fixture.mjs'
import { mutate } from './plugins-fixture.mjs'
import { lifecycle, save } from './pricing-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
let host
try {
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  host = await prepareConsole(context, { role: 'standalone', name: 'Price policy host' })
  const { page } = host
  await save(page)
  for (const policy of ['price-rules', 'price-fallback']) {
    console.log('[pricing] Publish and authorize ' + policy)
    const item = await install(page, policy, ['pricing.list'])
    await mutate(page, item, '启用插件')
    await lifecycle(page, policy, item.sha256)
  }
  assert.deepEqual(errors, [])
  console.log('[pricing] Both reviewed candidates passed, active policy unchanged')
} finally {
  await host?.close()
  await browser.close()
}

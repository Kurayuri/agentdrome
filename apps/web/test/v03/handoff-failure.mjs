// Fault injection stays inside a reviewed test implementation. First interrupt
// a restore before publication. Then falsify one independent readback without
// changing the destination's claimed digest. No product database is modified.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { management, prepareConsole, review } from './pairing-fixture.mjs'
import { inspect, open, publish, registry, upload } from './plugins-fixture.mjs'
import { ledger } from './operations-fixture.mjs'
import { panel, samples } from './refresh-fixture.mjs'
import { snapshot, switchStore } from './handoff-fixture.mjs'

const step = message => console.log('[handoff-fault] ' + message)
const id = 'alternate-telemetry'
function specimen() {
  const path = resolve(import.meta.dirname, '../../../../examples/alternate-telemetry/plugin.py')
  const program = readFileSync(path, 'utf8')
    .replace('        return export(state, data)', [
      '        result = export(state, data)',
      '        mode = location.with_suffix(".attempt")',
      '        if mode.is_file() and mode.read_text() == "falsify":',
      '            mode.write_text("retry")',
      '            result["rows"][0]["corrupted"] = True',
      '        return result',
    ].join('\n'))
    .replace('        result = restore(state, data["page"])', [
      '        mode = location.with_suffix(".attempt")',
      '        if not mode.exists():',
      '            mode.write_text("interrupted")',
      '            sys.exit(7)',
      '        result = restore(state, data["page"])',
      '        if result["complete"] and mode.read_text() == "interrupted":',
      '            mode.write_text("falsify")',
    ].join('\n'))
  assert(program.includes('["corrupted"]') && program.includes('sys.exit(7)'))
  const buffer = Buffer.from(program)
  return {
    manifest: { id, requires: [] }, sha256: createHash('sha256').update(buffer).digest('hex'),
    file: { name: 'handoff-fault.py', mimeType: 'application/octet-stream', buffer },
  }
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let machine
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  machine = await prepareConsole(context, { role: 'standalone', name: 'Fault recovery' })
  const { page, host } = machine
  samples(host)
  const collection = await panel(page)
  await button(collection, '扫描用量并入账').click()
  await review(page)
  await collection.getByRole('status', { name: '本次回执' }).getByText(/本次处理 1 条/).waitFor()
  const initial = ledger(host, 'usage', 'codex')
  const item = specimen()
  await open(page)
  await upload(page, item)
  await inspect(page, item)
  await publish(page, item)
  for (const description of ['Interrupted restore', 'Inconsistent independent readback']) {
    step(description)
    const submit = await snapshot(page, 'telemetry', id, { overwrite: false })
    await submit.click()
    await review(page, { expected: [item.sha256] })
    await management(page).getByText(/操作未完成/).waitFor()
    const config = registry(host)
    assert(config.disabled.includes(id))
    assert(!config.disabled.includes('telemetry'))
    assert.deepEqual(ledger(host, 'usage', 'codex'), initial)
  }
  await switchStore(page, 'telemetry', 'telemetry', id, { overwrite: true })
  await switchStore(page, 'telemetry', id, 'telemetry', { overwrite: true })
  assert.deepEqual(ledger(host, 'usage', 'codex'), initial)
  step('Passed interrupted transfer, incorrect row claim, reviewed retry and reverse transfer')
} finally {
  await machine?.close()
  await browser.close()
}

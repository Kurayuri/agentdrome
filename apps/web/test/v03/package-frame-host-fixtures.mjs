// Real directory packages. The small ProcessV1 fixture writes only a marker
// under the disposable service's HOME, and only after host confirmation.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { button } from './identity-fixture.mjs'
import { closeManagement, review } from './pairing-fixture.mjs'
import { card, fixture, open } from './plugins-fixture.mjs'
import { example } from './packages-media.mjs'
import { inspect, install, toggle, upload } from './packages-ui.mjs'

const media = process.env.AGENTDROME_TEST_PACKAGES || resolve(import.meta.dirname, '../../../../target/v03-j04/ready')

export function sample(id) {
  const item = example(id, join(media, id))
  assert(item.manifest.navigation.some(link => link.page), 'Build J03 examples with --pages')
  return item
}

export const writer = '记录测试数量'

export function changes(host) {
  const file = join(host.state, 'page-applied')
  return existsSync(file) ? readFileSync(file, 'utf8').trim().split('\n') : []
}

export function writingPackage(host) {
  const id = 'demo-page'
  const root = join(host.home, id)
  const capability = 'example.record'
  const component = fixture('1.0.0', 'demo-writer', {
    name: '测试记录', apps: [], requires: [],
    capabilities: [{ id: capability, title: writer, effect: 'write', visibility: 'public',
      input_schema: { type: 'object', properties: { count: { type: 'integer', minimum: 1 } },
        required: ['count'], additionalProperties: false } }],
  }, `
call = request["params"]
assert request["method"] == "invoke" and call["capability"] == "example.record"
assert call["app"] == "" and call["instance"] == "default"
count = call["input"]["count"]
if call["phase"] == "preview":
    result = {"count": count, "text": "<b>插件说明</b>"}
else:
    assert call["phase"] == "apply"
    with (home/"page-applied").open("a") as out: print(count, file=out)
    result = {"text": "PRIVATE-APPLY-RESULT"}
`)
  const html = '<main><section data-preview=""><label>记录数量<input name="count" type="number" min="1" value="3"/></label>' +
    '<button>忽略此标签</button></section></main>'
  const entry = 'bin/writer'
  const page = 'ui/count.html'
  const manifest = {
    format: 1, id, version: '1.0.0', minimum_host: sample('rust-quota').manifest.minimum_host,
    components: [{ runtime: 'process_v1', entry, manifest: component.manifest }],
    navigation: [{ title: writer, capability, plugin: component.manifest.id, page, queries: [] }],
    resources: [{ path: entry, sha256: component.sha256 },
      { path: page, sha256: createHash('sha256').update(html).digest('hex') }],
  }
  for (const dir of ['', 'bin', 'ui']) mkdirSync(join(root, dir), { mode: 0o700 })
  writeFileSync(join(root, entry), component.file.buffer, { mode: 0o700 })
  writeFileSync(join(root, page), html, { mode: 0o600 })
  writeFileSync(join(root, 'manifest.json'), JSON.stringify(manifest), { mode: 0o600 })
  return example(id, root)
}

export async function telemetry(page, enable) {
  await open(page, '已登记插件')
  const source = card(page, { manifest: { id: 'telemetry' } })
  await button(source, enable ? '启用插件' : '停用插件').click()
  await review(page, { expected: ['telemetry'] })
  await button(source, enable ? '停用插件' : '启用插件').waitFor()
  await closeManagement(page)
}

export async function activate(machine, item) {
  const { page, host } = machine
  await open(page, '目录包')
  await upload(page, item)
  await install(page, host, item, await inspect(page, item))
  for (const component of [...item.manifest.components].reverse()) {
    await toggle(page, host, item, component, true)
  }
  await closeManagement(page)
}

// Count typed reads/previews only. Never record a ticket, credential, template,
// invocation body or plugin result. The interrupted deep link must remain inert.
export function observe(page) {
  const commands = []
  page.on('request', request => {
    if (request.method() !== 'POST' || new URL(request.url()).pathname !== '/api/v1/management') return
    const { command } = request.postDataJSON()
    if (['plugins.page_read', 'plugins.page_write'].includes(command?.action))
      commands.push([command.type, command.action])
  })
  return commands
}

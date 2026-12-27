// The trace and fault trigger live beside a disposable host, outside its
// registry and plugin store. The production API never supplies these paths.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { example, staged } from './packages-media.mjs'
import { fixture } from './plugins-fixture.mjs'

export function probe(host) {
  const id = 'cordis-minimal'
  const { root, manifest } = staged(host, 'script', id)
  const entry = manifest.components[0].entry
  const source = join(root, entry)
  const file = join(host.home, 'events')
  const control = join(host.home, 'trigger')
  function mode(name) { writeFileSync(control, name) }
  mode('ready')
  const monitor = [
    'const disk = process.getBuiltinModule("node:fs")',
    'const mode = () => disk.readFileSync(' + JSON.stringify(control) + ', "utf8")',
    'const record = event => disk.appendFileSync(' + JSON.stringify(file) + ', Date.now() + " " + event + "\\n")',
    'record("boot")',
    'if (mode() === "crash") throw new Error("private-diagnostic-output")',
    'async function testRead() {',
    '  record("called")',
    '  if (mode() === "crash") process.kill(process.pid, "SIGKILL")',
    '  const until = Date.now() + 12000',
    '  while (mode() === "hold" && Date.now() < until) await new Promise(resolve => setTimeout(resolve, 30))',
    '  return { message: "synthetic-result" }',
    '}',
  ].join('\n')
  const original = readFileSync(source, 'utf8')
  const changed = original.replace(/ctx\.ad\.handle\('brief\.help',[\s\S]*?\)\);/, "ctx.ad.handle('brief.help', testRead);")
  assert.notEqual(changed, original, 'The synthetic trigger must replace the sample help handler')
  const script = monitor + '\n' + changed
  writeFileSync(source, script)
  manifest.resources.find(r => r.path === entry).sha256 = createHash('sha256').update(script).digest('hex')
  writeFileSync(join(root, 'manifest.json'), JSON.stringify(manifest) + '\n')
  function events(name) {
    if (!existsSync(file)) return []
    return readFileSync(file, 'utf8').trim().split('\n')
      .filter(s => s.endsWith(' ' + name)).map(s => Number(s.split(' ')[0]))
  }
  return { mode, events, item: example(id, root) }
}

export const independent = () => fixture('1', 'other-reader', {
  apps: [], requires: [], capabilities: [{ id: 'health.read', title: 'Other service', effect: 'read' }],
}, [
  'with (home/"other-calls").open("a") as output: print("read", file=output)',
  'result = {"message": "other-result"}',
].join('\n'))

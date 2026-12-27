// Offline, prebuilt J03 examples. Every modified tree is a fresh private copy.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { chmodSync, cpSync, lstatSync, mkdirSync, readFileSync, readdirSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'

const source = process.env.AGENTDROME_TEST_PACKAGES || resolve(import.meta.dirname, '../../../../target/v03-j03/ready')
const sample = id => join(source, id)
const sha = data => createHash('sha256').update(data).digest('hex')
const u64 = n => {
  const field = Buffer.alloc(8)
  field.writeBigUInt64BE(BigInt(n))
  return field
}

function regular(root) {
  assert(lstatSync(root).isDirectory())
  for (const item of readdirSync(root, { withFileTypes: true })) {
    const path = join(root, item.name)
    if (item.isDirectory()) regular(path)
    else assert(item.isFile() && lstatSync(path).nlink === 1)
  }
}

export function example(id, root = sample(id)) {
  regular(root)
  const manifest = JSON.parse(readFileSync(join(root, 'manifest.json')))
  assert.equal(manifest.id, id)
  const paths = ['manifest.json', ...manifest.resources.map(r => r.path)].sort()
  assert.deepEqual(readdirSync(root, { recursive: true }).filter(name => lstatSync(join(root, name)).isFile()).sort(), paths)
  const wire = [Buffer.from('ADPK1\n')]
  const inventory = createHash('sha256').update('agentdrome-package\0v1\0')
  for (const path of paths) {
    const data = readFileSync(join(root, path))
    if (path !== 'manifest.json') assert.equal(sha(data), manifest.resources.find(r => r.path === path).sha256)
    const header = Buffer.alloc(8)
    const name = Buffer.from(path)
    header.writeUInt32BE(name.length)
    header.writeUInt32BE(data.length, 4)
    wire.push(header, name, data)
    inventory.update(u64(name.length)).update(name).update(u64(data.length)).update(Buffer.from(sha(data), 'hex'))
  }
  const envelope = Buffer.concat(wire)
  return { root, manifest, sha256: inventory.digest('hex'), size: envelope.length, transport: sha(envelope) }
}

export function staged(host, name, id, media) {
  const source = example(id, media)
  const parent = join(host.state, 'staged-packages')
  mkdirSync(parent, { recursive: true, mode: 0o700 })
  const root = join(parent, name)
  cpSync(source.root, root, { recursive: true, errorOnExist: true, force: false })
  for (const path of ['', ...readdirSync(root, { recursive: true })]) {
    const file = join(root, path)
    chmodSync(file, lstatSync(file).isDirectory() || path.startsWith('bin/') ? 0o700 : 0o600)
  }
  return { ...source, root }
}

function writeManifest(item) {
  writeFileSync(join(item.root, 'manifest.json'), JSON.stringify(item.manifest, null, 2) + '\n')
}

export function invalid(host) {
  const ids = ['outside', 'symlink', 'duplicate', 'reserved', 'damaged']
  for (const name of ids) {
    const item = staged(host, name, 'cordis-minimal')
    const { manifest } = item
    const file = manifest.resources[0]
    const path = join(item.root, file.path)
    if (name === 'outside') file.path = '../outside.mjs'
    if (name === 'symlink') {
      unlinkSync(path)
      symlinkSync(join(sample('cordis-minimal'), file.path), path)
    }
    if (name === 'duplicate') manifest.components.push(manifest.components[0])
    if (name === 'reserved') {
      manifest.components[0].manifest.id = 'kicker'
      for (const entry of manifest.navigation) entry.plugin = 'kicker'
    }
    if (name === 'damaged') writeFileSync(path, '// changed')
    writeManifest(item)
  }
  return ids
}

export function variant(host, name, media) {
  const item = staged(host, name, 'usage-brief', media)
  const { root, manifest } = item
  const ts = manifest.components.find(c => c.runtime === 'cordis')
  const path = join(root, ts.entry)
  const marker = join(host.home, 'candidate-' + name)
  let script = readFileSync(path, 'utf8')
  manifest.version = '1.1.0'
  if (name === 'expanded') {
    ts.manifest.requires.push('provider.references')
    ts.manifest.permissions = ['local-data']
    const changed = script.replace(/^const manifest = JSON\.parse\(.*\)$/m,
      'const manifest = ' + JSON.stringify(ts.manifest))
    assert.notEqual(changed, script)
    script = changed
  } else {
    const observed = 'process.getBuiltinModule("node:fs").writeFileSync(' + JSON.stringify(marker) + ', "started")'
    script += '\n' + observed + '\n' + (name === 'interrupted' ?
      'await new Promise(resolve => setTimeout(resolve, 12000))' : 'throw new Error("synthetic startup failure")')
  }
  writeFileSync(path, script)
  manifest.resources.find(r => r.path === ts.entry).sha256 = sha(script)
  writeManifest(item)
  return { ...example('usage-brief', root), marker }
}

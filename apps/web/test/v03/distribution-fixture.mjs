// Build input for disposable Linux installations. No host reads this sidecar
// at runtime. The copied programs must match the table compiled into it.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import {
  chmodSync, closeSync, constants, copyFileSync, lstatSync, mkdirSync, openSync, readFileSync, readSync, writeFileSync,
} from 'node:fs'
import { dirname, join, resolve } from 'node:path'

const builtins = ['kicker', 'lmfpd', 'routing-fixed']

export function distribution(binary) {
  // Extracted bundles intentionally exclude the development inventory. Only
  // the primary test host may use the original build's copy, and only when
  // its bytes match. A W15 candidate always supplies its own inventory.
  const build = process.env.AGENTDROME_TEST_PACKAGE_BUILD
  const primary = process.env.AGENTDROME_TEST_BIN
  const packaged = build && primary && resolve(primary) === resolve(binary)
  if (packaged) {
    const reference = join(build, 'agentdrome')
    assert(lstatSync(reference).isFile() && lstatSync(binary).isFile())
    assert.equal(digest(binary), digest(reference), 'Build host does not match the extracted package')
  }
  const path = join(packaged ? build : dirname(binary), 'agentdrome-distribution.json')
  assert(lstatSync(path).isFile(), 'Expected the native build inventory alongside agentdrome')
  const table = JSON.parse(readFileSync(path, 'utf8'))
  assert.equal(table.format, 1)
  assert.match(table.target, /-linux-/)
  assert(Array.isArray(table.plugins) && table.plugins.length)
  const seen = new Set()
  for (const { id, sha256, manifest } of table.plugins) {
    assert.match(id, /^[a-z0-9-]+$/)
    assert(!seen.has(id), 'Duplicate program ' + id)
    seen.add(id)
    assert.equal(manifest.id, id)
    assert.match(sha256, /^[a-f0-9]{64}$/)
  }
  if (Object.hasOwn(table, 'builtins')) {
    assert.deepEqual(table.builtins, builtins, 'Expected the reviewed linked handlers in order')
    for (const id of builtins) assert(seen.has(id), 'Missing v1 reference for ' + id)
  }
  return { path, table }
}

export function digest(file) {
  const hash = createHash('sha256')
  const bytes = Buffer.allocUnsafe(256 * 1024)
  const fd = openSync(file, 'r')
  try {
    let count
    while ((count = readSync(fd, bytes)) > 0) hash.update(bytes.subarray(0, count))
    return hash.digest('hex')
  } finally { closeSync(fd) }
}

export function copyProgram(source, destination) {
  assert(lstatSync(source).isFile(), 'Expected an ordinary executable')
  copyFileSync(source, destination, constants.COPYFILE_FICLONE)
  chmodSync(destination, 0o700)
}

export function copyPlugins(table, source, destination) {
  for (const { id, sha256 } of table.plugins) {
    if (table.builtins?.includes(id)) continue
    const file = 'agentdrome-' + id
    const path = join(destination, file)
    copyProgram(join(source, file), path)
    assert.equal(digest(path), sha256, 'Build does not match the supplied program ' + id)
  }
}

// Each W15 version owns a separate host. Never copy its predecessor's marker
// or infer the execution kind from a filename or development version string.
export function copyRelease({ binary, table }, programs, directory) {
  mkdirSync(directory, { mode: 0o700 })
  copyPlugins(table, programs, directory)
  const host = join(directory, 'agentdrome')
  copyProgram(binary, host)
  if (table.builtins) {
    const marker = { format: 1, host_sha256: digest(host), plugins: table.builtins }
    writeFileSync(join(directory, 'agentdrome-builtins.json'), JSON.stringify(marker) + '\n', { mode: 0o600, flag: 'wx' })
  }
}

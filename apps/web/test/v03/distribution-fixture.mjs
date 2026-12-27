// Build input for disposable Linux installations. No host reads this sidecar
// at runtime. The copied programs must match the table compiled into it.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import {
  chmodSync, closeSync, constants, copyFileSync, lstatSync, openSync, readFileSync, readSync,
} from 'node:fs'
import { dirname, join } from 'node:path'

export function distribution(binary) {
  const path = join(dirname(binary), 'agentdrome-distribution.json')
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
    const file = 'agentdrome-' + id
    const path = join(destination, file)
    copyProgram(join(source, file), path)
    assert.equal(digest(path), sha256, 'Build does not match the supplied program ' + id)
  }
}

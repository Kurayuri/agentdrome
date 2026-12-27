// Build a second *real* version without changing the user's checkout,
// replacing the active host or changing a dependency revision.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { distribution } from './distribution-fixture.mjs'

export const root = resolve(import.meta.dirname, '../../../..')
export const source = resolve(process.env.AGENTDROME_TEST_BIN || join(root, 'target/debug/agentdrome'))
export const assets = resolve(process.env.AGENTDROME_TEST_WEB || join(root, 'apps/web/dist'))
export const plugins = resolve(process.env.AGENTDROME_TEST_PLUGINS || dirname(source))

export function buildCandidate(version, inventory) {
  if (process.env.AGENTDROME_TEST_NEXT_BIN) {
    const binary = resolve(process.env.AGENTDROME_TEST_NEXT_BIN)
    assert.deepEqual(distribution(binary).table, inventory.table, 'Both W15 versions must use the same programs')
    return binary
  }
  const target = join(root, 'target')
  const draft = mkdtempSync(join(target, 'v03-update-build-'))
  const name = 'agentdrome-w15-next'
  try {
    mkdirSync(join(draft, 'apps'), { recursive: true })
    for (const entry of ['Cargo.toml', 'Cargo.lock', 'apps/agentdrome', 'crates', 'plugins', 'examples/minimal/rust',
      'runtime/cordis/SHA256SUMS']) {
      cpSync(join(root, entry), join(draft, entry), { recursive: true })
    }
    const manifest = join(draft, 'apps/agentdrome/Cargo.toml')
    writeFileSync(manifest, readFileSync(manifest, 'utf8')
      .replace('name = "agentdrome"', 'name = "' + name + '"')
      .replace('version.workspace = true', 'version = "' + version + '"'))
    const lock = join(draft, 'Cargo.lock')
    writeFileSync(lock, readFileSync(lock, 'utf8')
      .replace(/name = "agentdrome"\nversion = "[^"]+"/, 'name = "' + name + '"\nversion = "' + version + '"'))
    execFileSync('cargo', ['build', '--locked', '--offline', '-p', name, '--target-dir', target], {
      cwd: draft, stdio: ['ignore', 'ignore', 'inherit'],
      env: { ...process.env, AGENTDROME_DISTRIBUTION: inventory.path },
    })
    return join(target, 'debug', name)
  } finally {
    rmSync(draft, { force: true, recursive: true })
  }
}

export function readVersion(executable) {
  const version = execFileSync(executable, ['--version'], { encoding: 'utf8' }).trim().split(' ').at(-1)
  assert.match(version, /^\d+\.\d+\.\d+$/)
  return version
}

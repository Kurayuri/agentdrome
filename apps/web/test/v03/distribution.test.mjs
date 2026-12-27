import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { copyRelease, distribution } from './distribution-fixture.mjs'
import { buildCandidate } from './updates-build.mjs'

const linked = ['kicker', 'lmfpd', 'routing-fixed']
const ids = [...linked, 'analysis']
const digest = text => createHash('sha256').update(text).digest('hex')
const marker = 'agentdrome-builtins.json'
let home

beforeEach(() => { home = mkdtempSync(join(tmpdir(), 'agentdrome-packaging-')) })
afterEach(() => {
  vi.unstubAllEnvs()
  rmSync(home, { recursive: true, force: true })
})

// Deliberately non-executable bytes. These checks only exercise packaging.
function installation(name, builtins) {
  const dir = join(home, name)
  mkdirSync(dir)
  const plugins = ids.map(id => {
    if (!builtins?.includes(id)) writeFileSync(join(dir, 'agentdrome-' + id), id)
    return { id, manifest: { id, protocol: 1 }, sha256: digest(id) }
  })
  const table = { format: 1, target: 'x86_64-unknown-linux-gnu', plugins, builtins }
  const binary = join(dir, 'agentdrome')
  writeFileSync(binary, name)
  const save = () => writeFileSync(join(dir, 'agentdrome-distribution.json'), JSON.stringify(table))
  save()
  return { binary, table, save }
}

it('keeps all v1 programs for a legacy release and binds each newer marker to its copied host', () => {
  const old = installation('base')
  const inventory = distribution(old.binary)
  const base = join(home, 'old-release')
  copyRelease({ binary: old.binary, table: inventory.table }, dirname(old.binary), base)
  expect(readdirSync(base).sort()).toEqual(['agentdrome', ...ids.map(id => 'agentdrome-' + id)].sort())
  expect(existsSync(join(base, marker))).toBe(false)
  for (const name of ['next', 'later']) {
    const candidate = installation(name, linked)
    vi.stubEnv('AGENTDROME_TEST_NEXT_BIN', candidate.binary)
    const dir = join(home, 'release-' + name)
    copyRelease(buildCandidate('0.2.2', inventory), dirname(candidate.binary), dir)
    expect(readdirSync(dir).sort()).toEqual(['agentdrome', 'agentdrome-analysis', marker].sort())
    expect(readFileSync(join(dir, 'agentdrome'), 'utf8')).toBe(name)
    expect(JSON.parse(readFileSync(join(dir, marker), 'utf8'))).toEqual({
      format: 1, host_sha256: digest(name), plugins: linked,
    })
  }
})

it('rejects missing, extra, duplicate or reordered builtin declarations', () => {
  const current = installation('current', linked)
  for (const list of [null, [], linked.slice(1), [...linked, 'analysis'], [...linked].reverse(), [...linked, linked[0]]]) {
    current.table.builtins = list
    current.save()
    expect(() => distribution(current.binary)).toThrow()
  }
  current.table.builtins = linked
  current.table.plugins.shift()
  current.save()
  expect(() => distribution(current.binary)).toThrow(/Missing v1 reference/)
})

it('only accepts the build inventory for a byte-identical extracted primary host', () => {
  const build = installation('verified', linked)
  const extracted = join(home, 'release')
  copyRelease(build, dirname(build.binary), extracted)
  const binary = join(extracted, 'agentdrome')
  expect(() => distribution(binary)).toThrow()
  vi.stubEnv('AGENTDROME_TEST_BIN', binary)
  vi.stubEnv('AGENTDROME_TEST_PACKAGE_BUILD', dirname(build.binary))
  expect(distribution(binary).table).toEqual(build.table)
  const next = installation('next')
  expect(distribution(next.binary).table).toEqual(next.table)
  writeFileSync(binary, 'different')
  expect(() => distribution(binary)).toThrow(/does not match/)
})

it('checks all reference declarations and hashes even across a layout change', () => {
  const old = installation('old')
  const inventory = distribution(old.binary)
  const next = installation('next', linked)
  vi.stubEnv('AGENTDROME_TEST_NEXT_BIN', next.binary)
  for (const change of [{ sha256: digest('changed') }, { manifest: { id: 'kicker', protocol: 2 } }]) {
    next.table.plugins[0] = { ...old.table.plugins[0], ...change }
    next.save()
    expect(() => buildCandidate('0.2.2', inventory)).toThrow(/same programs/)
  }
  writeFileSync(join(dirname(old.binary), 'agentdrome-analysis'), 'stale')
  expect(() => copyRelease({ binary: old.binary, table: inventory.table }, dirname(old.binary),
    join(home, 'corrupt'))).toThrow(/does not match/)
})

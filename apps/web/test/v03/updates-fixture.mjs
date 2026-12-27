// Genuine disposable distributions signed by an ephemeral test publisher.
// Release files, backup keys, account homes and OS adapters are all isolated.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash, generateKeyPairSync, sign } from 'node:crypto'
import {
  chmodSync, constants, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { assets, buildCandidate, plugins, readVersion, root, source } from './updates-build.mjs'
import { copyPlugins, copyProgram, digest, distribution } from './distribution-fixture.mjs'
import { button, loginAdmin } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'

const sha = bytes => createHash('sha256').update(bytes).digest('hex')
function newer(version) {
  const parts = version.split('.').map(Number)
  parts[2]++
  return parts.join('.')
}

function listing(folder, relative = '') {
  chmodSync(join(folder, relative), 0o700)
  const rows = []
  for (const entry of readdirSync(join(folder, relative), { withFileTypes: true })) {
    const name = join(relative, entry.name)
    if (entry.isDirectory()) rows.push(...listing(folder, name))
    else {
      assert(entry.isFile())
      if (relative) chmodSync(join(folder, name), 0o600)
      rows.push(digest(join(folder, name)) + '  ' + name + '\n')
    }
  }
  return rows.sort()
}

export async function buildReleases({ faults = false } = {}) {
  const base = readVersion(source)
  const next = newer(base)
  const inventory = distribution(source)
  assert(inventory.table.plugins.length >= 29, 'W15 requires the complete Linux distribution')
  const nextBin = buildCandidate(next, inventory)
  assert.equal(readVersion(nextBin), next)
  const folder = mkdtempSync(join(tmpdir(), 'agentdrome-releases-'))
  const close = () => rmSync(folder, { recursive: true, force: true })
  try {
    const builds = []
    const { publicKey, privateKey } = generateKeyPairSync('ed25519')
    const anchor = publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64')
    function pack(id, bin, version, manager = 1) {
      const directory = join(folder, id)
      if (id === 'base') {
        mkdirSync(directory, { mode: 0o700 })
        copyPlugins(inventory.table, plugins, directory)
        // The development host still reports 0.2.1. Both signed variants
        // carry the actual locked runtime, unlike the archived 0.2.1.
        const runtime = join(directory, 'runtime/cordis')
        cpSync(join(dirname(source), 'runtime/cordis'), runtime, { recursive: true })
        execFileSync('python3', ['-B', join(root, 'scripts/cordis.py'), 'verify', '--output', runtime])
        cpSync(assets, join(directory, 'web'), { recursive: true })
        // The developer's umask may be group-writable. Pack immutable inputs.
      } else {
        cpSync(join(folder, 'base'), directory, { recursive: true, mode: constants.COPYFILE_FICLONE })
        chmodSync(directory, 0o700)
        rmSync(join(directory, 'SHA256SUMS'))
      }
      copyProgram(bin, join(directory, 'agentdrome'))
      writeFileSync(join(directory, 'fixture-release'), id + '\n', { mode: 0o600 })
      const sums = listing(directory).join('')
      writeFileSync(join(directory, 'SHA256SUMS'), sums, { mode: 0o600 })
      builds.push({ id, version, platform: 'linux-x86_64', manager, data: 1, sha256: sha(sums) })
    }
    pack('base', source, base)
    pack('next', nextBin, next)
    if (faults) {
      // A fully signed package whose real executable reports the wrong version.
      pack('wrong', source, newer(next))
      pack('future', nextBin, newer(newer(next)), 2)
    }
    const index = Buffer.from(JSON.stringify({ format: 1, releases: builds }))
    const signature = sign(null, index, privateKey)
    writeFileSync(join(folder, 'catalog-v1.json'), index, { mode: 0o600 })
    writeFileSync(join(folder, 'catalog-v1.sig'), signature, { mode: 0o600 })
    const env = { AGENTDROME_RELEASES: folder, AGENTDROME_RELEASE_KEY: anchor }
    const bin = join(folder, 'base/agentdrome')
    const web = join(folder, 'base/web')
    return { folder, base, next, builds, env, bin, web, settings: { bin, web, env }, close }
  } catch (error) {
    close()
    throw error
  }
}

export const grants = ['updates.read', 'updates.install', 'updates.recover']
export const journal = machine => {
  const path = join(machine.host.state, 'supervisor/updates.json')
  return existsSync(path) ? JSON.parse(readFileSync(path, 'utf8')) : null
}

export async function untilUpdate(condition, message, timeout = 45_000) {
  const deadline = Date.now() + timeout
  while (Date.now() < deadline) {
    const result = await condition()
    if (result) return result
    await delay(50)
  }
  throw new Error(message)
}

export async function openUpdates(page) {
  await page.bringToFront()
  const panel = management(page)
  if (!await panel.isVisible()) await button(page, '管理中心').click()
  await button(panel, '升级与恢复').click()
  return panel
}

export async function openReport(page) {
  const panel = await openUpdates(page)
  await panel.getByRole('region', { name: '实时版本' }).waitFor()
  return panel
}

export async function waitReceipt(machine, previous, phase = 'healthy') {
  const current = await untilUpdate(() => {
    const row = journal(machine)?.history[0]
    return row && row.id !== previous && ['healthy', 'completed', 'interrupted', 'recovered', 'failed'].includes(row.phase) && row
  }, 'No terminal release receipt')
  assert.equal(current.phase, phase, 'Unexpected release result for ' + current.change.type)
  return current
}

export async function approve(page, target, label, { phase, expected = [], container = management(page) } = {}) {
  const previous = journal(target)?.history[0]?.id
  await button(container, label).click()
  await review(page, { expected })
  return waitReceipt(target, previous, phase)
}

export async function restored(machine, receipt) {
  await machine.page.bringToFront()
  await loginAdmin(machine.page, machine.host)
  const panel = await openReport(machine.page)
  await panel.getByText('操作 ID · ' + receipt.id, { exact: true }).waitFor()
  return panel
}

export function peerStatus(page, target) {
  return management(page).getByRole('region', { name: target.name + ' · 升级状态', exact: true })
}

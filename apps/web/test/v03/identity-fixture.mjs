// Disposable Linux host and virtual user-verifying authenticator. Helpers only
// start installed software, read deployment metadata and operate visible UI.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

const app = resolve(import.meta.dirname, '../..')
const executable = process.env.AGENTDROME_TEST_BIN || resolve(app, '../../target/debug/agentdrome')
const assets = process.env.AGENTDROME_TEST_WEB || resolve(app, 'dist')

export async function createHost({
  role = 'standalone', name = 'Test console', port = 0, peerListen,
  env = {}, args = [], bin = executable, web = assets, startImmediately = true,
} = {}) {
  const program = resolve(bin)
  const ui = resolve(web)
  assert(existsSync(program) && existsSync(join(ui, 'index.html')), 'Build Agentdrome and apps/web first')
  const home = mkdtempSync(join(tmpdir(), 'agentdrome-browser-'))
  const state = join(home, 'state')
  const endpoint = join(state, 'endpoint.json')
  for (const folder of ['.codex/sessions', '.gemini', '.config', '.local/share', 'tmp']) {
    mkdirSync(join(home, folder), { mode: 0o700, recursive: true })
  }

  let child
  let closed = false
  let actualPort = port
  const running = () => child && child.exitCode === null && child.signalCode === null
  async function start() {
    assert(!closed && !running(), 'Fixture host is closed or already running')
    const request = [
      '--home', state, 'serve', '--role', role, '--name', name,
      '--port', String(actualPort), '--web-dir', ui,
      ...(peerListen ? ['--peer-listen', peerListen] : []), ...args,
    ]
    const previous = existsSync(endpoint) ? readFileSync(endpoint, 'utf8') : ''
    let failed = false
    child = spawn(program, request, {
      cwd: home,
      env: {
        PATH: [home, dirname(process.execPath), '/usr/bin', '/bin'].join(':'),
        LANG: 'C.UTF-8',
        AGENTDROME_CODEX_HOME: join(home, '.codex'),
        AGENTDROME_AGY_HOME: join(home, '.gemini'),
        AGENTDROME_CODEX_BIN: join(home, 'codex'),
        AGENTDROME_AGY_BIN: join(home, 'agy'),
        ...env,
        HOME: home, TMPDIR: join(home, 'tmp'), AGENTDROME_HOME: state,
      },
      stdio: 'ignore',
    })
    child.once('error', () => { failed = true })
    const deadline = Date.now() + 30_000
    while (Date.now() < deadline) {
      if (failed || !running()) throw new Error('Disposable host could not start (' + role + ')')
      if (existsSync(endpoint)) {
        const marker = readFileSync(endpoint, 'utf8')
        if (marker !== previous) {
          actualPort = JSON.parse(marker).port
          assert(Number.isInteger(actualPort) && actualPort > 0)
          return
        }
      }
      await delay(50)
    }
    throw new Error('Timed out starting disposable host')
  }

  async function stop(signal = 'SIGTERM') {
    if (!running() || !child.pid) return
    const exit = once(child, 'exit')
    child.kill(signal)
    const timer = setTimeout(() => child.kill('SIGKILL'), 5000)
    try { await exit } finally { clearTimeout(timer) }
  }

  async function close() {
    if (closed) return
    closed = true
    await stop()
    rmSync(home, { recursive: true, force: true })
  }

  try {
    if (startImmediately) await start()
    return {
      home, state, get port() { return actualPort },
      get pid() { return running() ? child.pid : undefined },
      get origin() { return 'http://localhost:' + actualPort },
      start, stop, close,
      async restart(signal) { await stop(signal); await start() },
    }
  } catch (error) {
    await close()
    throw error
  }
}

export async function virtualAuthenticator(page) {
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('WebAuthn.enable')
  async function add() {
    const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', {
      options: {
        protocol: 'ctap2', transport: 'usb', hasResidentKey: true, hasUserVerification: true,
        isUserVerified: true, automaticPresenceSimulation: true,
      },
    })
    return {
      present: enable => cdp.send('WebAuthn.setAutomaticPresenceSimulation', { authenticatorId, enabled: enable }),
      verified: enable => cdp.send('WebAuthn.setUserVerified', { authenticatorId, isUserVerified: enable }),
      remove: () => cdp.send('WebAuthn.removeVirtualAuthenticator', { authenticatorId }),
    }
  }
  const primary = await add()
  return { primary, add, close: () => cdp.detach() }
}

export const button = (page, name) => page.getByRole('button', { name, exact: true })
const waitForAdmin = async page => {
  await button(page, '登录与权限').filter({ hasText: '管理员' }).waitFor()
}

export async function registerAdmin(page, host, { name = 'Test administrator', label = 'Test authenticator' } = {}) {
  await page.goto(host.origin)
  // Bootstrap is the one-time credential supplied at installation, never the
  // private link or the CLI token from endpoint.json.
  const bootstrap = readFileSync(join(host.state, 'bootstrap.txt'), 'utf8').trim()
  await page.getByLabel('一次性引导码', { exact: true }).fill(bootstrap)
  await page.getByLabel('管理员名称', { exact: true }).fill(name)
  await page.getByLabel('通行密钥名称', { exact: true }).fill(label)
  await button(page, '登记管理员并登录').click()
  await waitForAdmin(page)
}

export async function loginAdmin(page, host) {
  if (host) await page.goto(host.origin)
  await button(page, '使用通行密钥登录').click()
  await waitForAdmin(page)
}

export async function reauthenticate(page) {
  await button(page, '登录与权限').click()
  const modal = page.getByRole('dialog', { name: '登录与权限' })
  await button(modal, '再次验证').click()
  await modal.getByText('已再次验证身份。', { exact: true }).waitFor()
  await button(modal, '关闭').click()
}

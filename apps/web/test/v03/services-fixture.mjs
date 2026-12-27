// Linux-only test user manager. PATH contains the two adapters and any
// explicitly supplied fixture-only directories.
// All Agentdrome parents and children, including the systemd handoff, are
// real processes owned and reaped by this disposable test.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { operation } from './operations-fixture.mjs'
import { button, createHost } from './identity-fixture.mjs'
import { attachConsole, management, openPairing, peerAddress, peerCard, review, switchTarget } from './pairing-fixture.mjs'

const root = resolve(import.meta.dirname, '../../../..')
const defaultBinary = resolve(process.env.AGENTDROME_TEST_BIN || join(root, 'target/debug/agentdrome'))
const defaultWeb = resolve(process.env.AGENTDROME_TEST_WEB || join(root, 'apps/web/dist'))
const plugins = resolve(process.env.AGENTDROME_TEST_PLUGINS || dirname(defaultBinary))

const adapter = `#!/usr/bin/python3
import json, os, socket, sys
with socket.socket(socket.AF_UNIX) as pipe:
    pipe.connect(os.path.join(os.environ['HOME'], 'manager.sock'))
    pipe.sendall(json.dumps([os.path.basename(sys.argv[0]), *sys.argv[1:]]).encode())
    response = json.loads(pipe.makefile().readline())
sys.stdout.write(response['out'])
sys.exit(response['code'])
`

export async function until(condition, message) {
  const end = Date.now() + 20_000
  while (Date.now() < end) {
    if (await condition()) return
    await delay(100)
  }
  throw new Error(message)
}

function manager(host, env, peerListen, binary, web) {
  const name = 'agentdrome-' + createHash('sha256').update(host.state).digest('hex').slice(0, 16) + '.service'
  const file = join(host.home, '.config/systemd/user', name)
  let child
  let enabled = false
  const alive = () => child && child.exitCode === null && child.signalCode === null
  const info = { name, file, changes: [], fault: null, errors: [], background: () => alive() ? child.pid : null }
  async function run(tool, ...args) {
    if (tool === 'loginctl') {
      assert.deepEqual(args, ['show-user', String(process.getuid()), '--property=Linger', '--value'])
      return 'no'
    }
    assert.equal(tool, 'systemctl')
    assert.deepEqual(args.splice(0, 3), ['--user', '--no-pager', '--no-ask-password'])
    const [verb, unit] = args
    if (verb !== 'daemon-reload') assert.equal(unit, name)
    if (verb === 'show') {
      assert.equal(args[2], '--all')
      const exists = existsSync(file)
      const data = {
        LoadState: exists ? 'loaded' : 'not-found', FragmentPath: exists ? file : '',
        DropInPaths: info.fault === 'override' ? '/unrelated.conf' : '',
        NeedDaemonReload: 'no', ActiveState: alive() ? 'active' : 'inactive',
        SubState: alive() ? 'running' : 'dead', MainPID: alive() ? child.pid : 0,
        UnitFileState: !exists ? '' : enabled ? 'enabled' : 'disabled',
      }
      return Object.entries(data).map(([key, value]) => key + '=' + value).join('\n')
    }
    info.changes.push(verb)
    if (verb === 'daemon-reload') {
      assert.deepEqual(args, ['daemon-reload'])
    } else if (verb === 'start') {
      assert(!alive())
      const config = readFileSync(file, 'utf8')
      const line = config.split('\n').find(row => row.startsWith('ExecStart='))
      const expected = 'ExecStart=:"' + binary + '" --home "' + host.state +
        '" serve --supervise --under-systemd --port ' + host.port +
        (peerListen ? ' --peer-listen ' + peerListen : '') + ' --web-dir "' + web + '"'
      assert.equal(line, expected)
      // Spawn only the expected binary with known options from the fixture.
      child = spawn(binary, [
        '--home', host.state, 'serve', '--supervise', '--under-systemd', '--port', String(host.port),
        ...(peerListen ? ['--peer-listen', peerListen] : []), '--web-dir', web,
      ], {
        cwd: host.home, stdio: 'ignore',
        env: {
          AGENTDROME_CODEX_BIN: join(host.home, 'codex'), AGENTDROME_AGY_BIN: join(host.home, 'agy'),
          AGENTDROME_CODEX_HOME: join(host.home, '.codex'), AGENTDROME_AGY_HOME: join(host.home, '.gemini'),
          ...env, HOME: host.home, AGENTDROME_HOME: host.state, TMPDIR: join(host.home, 'tmp'),
        },
      })
      await once(child, 'spawn')
    } else {
      assert(['enable', 'disable'].includes(verb))
      assert.deepEqual(args, [verb, name])
      enabled = verb === 'enable'
    }
    return ''
  }
  const server = createServer(socket => {
    socket.on('error', () => { /* Host closed. */ })
    socket.once('data', async bytes => {
      try {
        const request = JSON.parse(bytes)
        const failed = info.fault === 'offline' || (info.fault === 'reload' && request.includes('daemon-reload'))
        const out = failed ? '' : await run(...request)
        socket.end(JSON.stringify({ out, code: failed ? 1 : 0 }) + '\n')
      } catch (error) {
        info.errors.push(error)
        socket.end('{"code":1,"out":""}\n')
      }
    })
  })
  return {
    ...info,
    async start() {
      server.listen(join(host.home, 'manager.sock'))
      await once(server, 'listening')
      return info
    },
    async close() {
      if (alive()) {
        const exit = once(child, 'exit')
        child.kill('SIGTERM')
        const timer = setTimeout(() => child.kill('SIGKILL'), 7000)
        try { await exit } finally { clearTimeout(timer) }
      }
      server.close()
    },
  }
}

// Normal development builds use an instrumented analysis plugin. Signed
// releases must use the exact plugins shipped with the selected binary.
function instrument(sandbox) {
  const programs = join(sandbox, 'plugins')
  mkdirSync(programs, { mode: 0o700 })
  const sentinel = join(sandbox, 'plugin-calls')
  writeFileSync(sentinel, '', { mode: 0o600 })
  for (const file of readdirSync(plugins)) {
    if (!file.startsWith('agentdrome-') || file.endsWith('.d')) continue
    const path = join(plugins, file)
    if (file === 'agentdrome-analysis') {
      writeFileSync(join(programs, file), `#!/usr/bin/python3
import os, sys
with open(${JSON.stringify(sentinel)}, 'a') as log:
    log.write('load\\n')
os.execv(${JSON.stringify(path)}, sys.argv)
`, { mode: 0o700 })
    } else {
      symlinkSync(path, join(programs, file))
    }
  }
  return {
    programs,
    launches: () => readFileSync(sentinel, 'utf8').trim().split('\n').filter(Boolean).length,
  }
}

export async function consoleHost(context, {
  name = 'Service node', role = 'node', supervised = true,
  bin, web = defaultWeb, env: extraEnv = {}, args = [], prepare,
} = {}) {
  const sandbox = mkdtempSync(join(tmpdir(), 'agentdrome-manager-'))
  const adapters = join(sandbox, 'bin')
  mkdirSync(adapters, { mode: 0o700 })
  for (const tool of ['systemctl', 'loginctl']) writeFileSync(join(adapters, tool), adapter, { mode: 0o700 })
  const probe = bin ? undefined : instrument(sandbox)
  const env = {
    LANG: 'C.UTF-8', ...(probe && { AGENTDROME_PLUGIN_DIR: probe.programs }),
    ...extraEnv, PATH: [adapters, extraEnv.PATH].filter(Boolean).join(':'),
  }
  const binary = resolve(bin || defaultBinary)
  const peerListen = role === 'hub' ? await peerAddress() : undefined
  const host = await createHost({
    role, name, peerListen, env, bin: binary, web, startImmediately: false,
    args: supervised ? ['--supervise', ...args] : args,
  })
  const managerServer = manager(host, env, peerListen, binary, resolve(web))
  let console
  async function close() {
    try {
      await managerServer.close()
      await console?.page.close()
    } finally {
      await host.close()
      rmSync(sandbox, { recursive: true, force: true })
    }
  }
  try {
    const mock = await managerServer.start()
    await prepare?.(host, env)
    await host.start()
    console = await attachConsole(context, { host, name, peerListen })
    if (probe) assert(probe.launches() >= 1, 'Plugin discovery sentinel not detected')
    return { ...console, mock, launches: probe?.launches, binary, web: resolve(web), close }
  } catch (failure) {
    await close()
    throw failure
  }
}

export const latest = target => {
  const file = join(target.host.state, 'supervisor/state.json')
  return existsSync(file) && JSON.parse(readFileSync(file, 'utf8')).latest
}
export const alive = pid => existsSync('/proc/' + pid)

export async function open(page) {
  await page.bringToFront()
  const dialog = management(page)
  if (!await dialog.isVisible()) await button(page, '管理中心').click()
  await button(dialog, '用户服务').click()
  await dialog.getByRole('region', { name: '业务进程' }).waitFor()
  return dialog
}

export async function processes(page, maintenance = false) {
  const panel = await open(page)
  await panel.getByText(maintenance ? '业务已停止' : '业务运行中', { exact: true }).waitFor()
  const pid = async regex => {
    const text = await panel.getByText(regex).innerText()
    const value = Number(text.split(' ').at(-1))
    assert(value > 0 && alive(value), 'The displayed process does not exist')
    return value
  }
  const manager = await pid(/^管理 PID /)
  const child = await pid(maintenance ? /^维护端点 PID / : /^业务 PID /)
  assert.notEqual(manager, child)
  const parent = Number(/^PPid:\s+(\d+)/m.exec(readFileSync('/proc/' + child + '/status', 'utf8'))[1])
  assert.equal(parent, manager, 'Expected an independent manager with its own child')
  return { manager, child }
}

export async function action(page, target, title, { cancel = false, fail = false } = {}) {
  const panel = management(page)
  await button(panel, title).click()
  const preview = page.getByRole('dialog', { name: '核对管理操作' })
  const id = (await preview.getByText(/^操作 ID /).innerText()).split(' ').at(-1)
  await review(page, { expected: [target.name, target.mock.name], cancel })
  if (cancel) {
    operation(target.host, id, 'cancelled', ['preview', 'cancelled'])
    return id
  }
  await until(() => {
    if (target.mock.errors.length) throw target.mock.errors[0]
    const row = latest(target)
    if (row?.id !== id) return false
    if (row.stage === 'failed' && !fail) throw new Error('Unexpected service failure for ' + title)
    return row.stage === (fail ? 'failed' : 'completed')
  }, 'Supervisor did not report ' + title)
  operation(target.host, id, fail ? 'failed' : 'succeeded')
  return id
}

export async function reconnect(hub, node) {
  const page = hub.page
  await page.reload()
  await openPairing(page)
  await peerCard(page, node.name).getByText('在线', { exact: true }).waitFor()
  await switchTarget(page, node.name)
  return open(page)
}

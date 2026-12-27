// Only the synthetic official CLI knows this fixture's Unix control socket.
// The process IDs, WebSocket RPC and stop/start transitions are real. Native
// operations are still requested solely through the management panel.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, readFileSync, unlinkSync } from 'node:fs'
import { createServer } from 'node:net'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { installLogins } from '../login-fixture.mjs'
import { closeManagement, review } from '../pairing-fixture.mjs'
import { openCatalog } from './accounts-fixture.mjs'
import { root } from './evidence.mjs'
import { exchange } from './accounts-exchange.mjs'

export const nativeClient = `
if args == ['features', 'list'] and home == root / '.codex':
    print('code_mode_host beta true')
    print('auth_elicitation stable false')
    print('private-field stable true')
    sys.exit(0)
if args[:2] == ['app-server', 'daemon']:
    if home != root / '.codex':
        print(json.dumps({'status':'stopped'}))
        sys.exit(0)
    import socket
    assert len(args) == 3 and args[2] in ('start','stop','version')
    with socket.socket(socket.AF_UNIX) as control:
        control.settimeout(6)
        control.connect(str(root/'daemon-control'))
        control.sendall((args[2]+'\\n').encode())
        print(control.makefile('r').readline().strip())
    sys.exit(0)
`

const server = `
from pathlib import Path
from local_alignment import Features
from native import CodexServer
import os
home = Path.home()
class Client(Features):
    def dispatch(self, method, params):
        if method.startswith('config'):
            result = CodexServer.dispatch(self, method, params)
        else:
            result = super().dispatch(method, params)
        with (home/'native-events').open('a') as events:
            print(method, file=events)
        return result
app = Client(home / '.codex')
app.file = str(home / '.codex/config.toml')
print('ready',flush=True)
app.serve_forever()
`

export async function prepareNative(ctx) {
  const { host } = ctx
  if (!ctx.development) installLogins(host, { codexFallback: nativeClient })
  const socket = join(host.home, '.codex/rpc.sock')
  const log = join(host.home, 'native-events')
  let child
  async function stop() {
    if (child && child.exitCode === null && child.signalCode === null) {
      const exited = once(child, 'exit')
      child.kill('SIGTERM')
      await exited
    }
    child = undefined
    if (existsSync(socket)) unlinkSync(socket)
  }
  async function perform(action) {
    if (action === 'start') {
      assert(!child)
      child = spawn('/usr/bin/python3', ['-B', '-c', server], {
        cwd: join(root, 'tests/framework'), env: { HOME: host.home, PATH: '/usr/bin:/bin' }, stdio: ['ignore','pipe','ignore'],
      })
      const [ready] = await once(child.stdout, 'data', { signal: AbortSignal.timeout(4500) })
      assert.equal(ready.toString().trim(), 'ready')
    } else if (action === 'stop') await stop()
    else assert.equal(action, 'version')
    return { status: child ? 'running' : 'stopped', socketPath: socket, appServerVersion: '0.177.4' }
  }
  const broker = createServer(connection => {
    connection.once('data', line => {
      void perform(line.toString().trim()).then(data => connection.end(JSON.stringify(data) + '\n'))
        .catch(() => connection.destroy())
    })
    connection.on('error', () => {})
  })
  broker.listen(join(host.home, 'daemon-control'))
  await once(broker, 'listening')
  ctx.cleanup(async () => { await stop(); await new Promise(resolve => broker.close(resolve)) })
  ctx.native = {
    pid: () => child?.pid,
    writes: method => existsSync(log) ? readFileSync(log, 'utf8').split('\n').filter(line => line === method).length : 0,
  }
}

export async function native(ctx) {
  const { page, host, target, evidence } = ctx
  const panel = await openCatalog(page, '原生客户端')
  const process = panel.getByRole('article', { name: '原生进程' })
  const pid = ctx.native.pid
  const writeCount = () => ctx.native.writes('experimentalFeature/enablement/set')
  await process.getByText(/已停止/).waitFor()
  assert.equal(pid(), undefined)
  await button(process, '预演启动').click()
  await review(page, { cancel: true, expected: [target.name, 'native.control'] })
  assert.equal(pid(), undefined)
  await button(process, '预演启动').click()
  await review(page, { expected: [target.name, 'native.control'], privateText: host.home })
  const first = pid()
  assert(first && existsSync('/proc/' + first))
  await process.getByText(new RegExp('PID ' + first + ' · ')).waitFor()
  await button(panel, '检查共享配置').click()
  await button(panel, '预演对齐 code_mode_host').waitFor()
  assert(!(await panel.innerText()).includes('private-field'))
  assert.equal(writeCount(), 0)
  await button(panel, '预演对齐 code_mode_host').click()
  await review(page, { expected: ['code_mode_host', 'native.align'], privateText: host.home })
  await panel.getByRole('row').filter({ hasText: 'code_mode_host' }).getByText('一致').waitFor()
  assert.equal(writeCount(), 1)
  assert.equal(pid(), first)
  await button(panel, '收起诊断').click()
  await button(process, '预演重启').click()
  await review(page, { expected: [String(first), 'native.control'] })
  const next = pid()
  assert(next && first !== next && !existsSync('/proc/' + first))
  await process.getByText(new RegExp('PID ' + next + ' · ')).waitFor()
  if (ctx.development) {
    await closeManagement(page)
    await exchange(ctx)
    await openCatalog(page, '原生客户端')
    await process.getByText(new RegExp('PID ' + next + ' · ')).waitFor()
  }
  await button(process, '预演停止').click()
  await review(page, { expected: [String(next), 'native.control'] })
  await process.getByText(/已停止/).waitFor()
  assert(!existsSync('/proc/' + next))
  await panel.getByLabel('目标应用').selectOption('agy')
  await button(panel, '检查共享配置').click()
  await panel.getByText(/未检查系统密钥环/).waitFor()
  await button(panel, '核验本机安装').click()
  await panel.getByText(/下次启动 · 未知 · 未安装/).waitFor()
  assert(await button(panel, '预演安装稳定版').isDisabled())
  assert(await button(panel, '预演回退版本').isDisabled())
  await button(panel, '预演联网检查').click()
  await review(page, { cancel: true, expected: [target.name, 'native.network'], privateText: host.home })
  assert(await button(panel, '预演安装稳定版').isDisabled())
  evidence('B05', '核实原生进程、共享配置、版本和不同授权', '合成 daemon 真实 PID 随重启更换，单项开关只写一次，停止后进程退出。SSH Hub 本机无安装，联网预演取消，无安装和回退操作')
  await closeManagement(page)
}

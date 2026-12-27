// The Linux service tests observe a private copy of the exact executable.
// IN_OPEN includes digest checks as well as execution; it is not a run count.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { DatabaseSync } from 'node:sqlite'
import { button } from './identity-fixture.mjs'
import { closeManagement } from './pairing-fixture.mjs'

const watcher = `
import ctypes, os, struct, sys
lib = ctypes.CDLL(None, use_errno=True)
fd = lib.inotify_init1(os.O_CLOEXEC | os.O_NONBLOCK)
wd = lib.inotify_add_watch(fd, os.fsencode(sys.argv[1]), 0x20)
if wd < 0:
    raise OSError(ctypes.get_errno(), 'cannot watch private plugin')
print('ready')
for line in sys.stdin:
    opened = False
    while True:
        try:
            events = os.read(fd, 65536)
        except BlockingIOError:
            break
        # A single file watch has no trailing name. Fail on lost events,
        # removal, or watch invalidation instead of reporting silence.
        for watch, mask, cookie, length in struct.iter_unpack('iIII', events):
            if watch != wd or mask != 0x20 or length:
                raise RuntimeError('invalid plugin observation')
            opened = True
    print('opened' if opened else 'quiet')
`

export async function watchProgram(file) {
  const child = spawn('/usr/bin/python3', ['-B', '-u', '-c', watcher, file], { stdio: ['pipe', 'pipe', 'inherit'] })
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
  const closed = once(child, 'close')
  assert.equal((await lines.next()).value, 'ready', 'Plugin observer failed to start')
  return {
    async drain(expected) {
      child.stdin.write('\n')
      const { value } = await lines.next()
      assert(['opened', 'quiet'].includes(value), 'Plugin observer unexpectedly exited')
      if (expected !== undefined) assert.equal(value, expected)
    },
    async close() {
      child.stdin.end()
      assert.deepEqual(await closed, [0, null])
    },
  }
}

function nodeId(machine) {
  const db = new DatabaseSync(join(machine.host.state, 'host.sqlite3'), { readOnly: true, timeout: 2000 })
  try {
    return JSON.parse(db.prepare("SELECT v FROM kv WHERE k = 'identity'").get().v).id
  } finally { db.close() }
}

// Signed multi-machine releases share immutable binaries. In every mode,
// independently match the browser responses to the intended node's identity.
export async function observeBusiness(page, machine, maintenance) {
  const id = nodeId(machine)
  const remote = page !== machine.page
  const refresh = button(page.locator('.page-title'), '刷新')
  const nav = name => page.getByRole('navigation').getByRole('link', { name, exact: true }).click()
  await closeManagement(page)
  await nav('概览')
  const [response] = await Promise.all([
    page.waitForResponse(reply => {
      const url = new URL(reply.url())
      return url.pathname === '/api/v1/snapshot' && url.searchParams.get('node') === (remote ? id : null)
    }),
    refresh.click(),
  ])
  assert(response.ok())
  const snapshot = await response.json()
  assert.equal(snapshot.node.id, id)
  assert.equal(snapshot.node.online, true)
  if (maintenance) {
    assert.deepEqual(snapshot.plugins, [], 'Maintenance must not register business plugins')
    await machine.observer?.drain('quiet')
    return
  }
  const analysis = snapshot.plugins.find(plugin => plugin.manifest.id === 'analysis')
  assert(analysis?.builtin && analysis.enabled && analysis.status === 'ready')
  assert.equal(analysis.source, 'distribution')
  assert.equal(analysis.execution, 'process_v1')
  await nav('分析看板')
  await page.getByRole('combobox', { name: '报表视图' }).selectOption('usage')
  await page.locator('.report-options').getByText(/^共 .+ 组$/).waitFor()
  // Discard any initial package verification and require a fresh read.
  await machine.observer?.drain()
  const [report] = await Promise.all([
    page.waitForResponse(reply => {
      if (new URL(reply.url()).pathname !== '/api/v1/invoke') return false
      const body = reply.request().postDataJSON()
      return body?.node === id && body.capability === 'analysis.usage'
    }),
    refresh.click(),
  ])
  assert(report.ok())
  assert.equal((await report.json()).status, 'ok')
  await nav('概览')
  await machine.observer?.drain('opened')
}

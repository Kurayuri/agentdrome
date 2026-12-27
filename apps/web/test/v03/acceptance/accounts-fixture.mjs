import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { DatabaseSync } from 'node:sqlite'
import { button } from '../identity-fixture.mjs'
import { management, review } from '../pairing-fixture.mjs'
import { inspect, state } from './evidence.mjs'

export async function openCatalog(page, name = '账号与分配') {
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), name).click()
  const panel = management(page).getByRole('region', { name, exact: true })
  const gate = button(panel, '再次验证身份')
  await panel.waitFor()
  if (await gate.isVisible()) {
    await gate.click()
    await gate.waitFor({ state: 'hidden' })
  }
  return panel
}

export function snapshot(host, name, sql) {
  const path = join(host.home, name + '.db')
  const db = new DatabaseSync(path)
  try {
    db.exec(sql)
    // The test crosses the real transfer boundary with an unrelated page.
    db.exec('CREATE TABLE padding(payload BLOB); INSERT INTO padding VALUES(zeroblob(300000))')
  } finally {
    db.close()
  }
  return path
}

export function accounts(host) {
  return inspect(host, 'data/accounts/accounts.sqlite3', 'SELECT public FROM accounts').map(row => JSON.parse(row.public))
}

// Read only each binding's selection and revision. The verification proof
// and the rest of the per-operator login state need not leave SQLite.
export function loginSelections(host) {
  return inspect(host, 'host.sqlite3', `
    SELECT k, json_extract(v, '$.selected') AS selected, json_extract(v, '$.revision') AS revision
    FROM kv WHERE k GLOB 'management.login.v1.*' ORDER BY k`)
}

export async function upload(ctx, panel, file, source) {
  const { page, target } = ctx
  await button(panel, '迁入目录').click()
  await panel.getByLabel('独立目录快照').setInputFiles(file)
  await button(panel, '核准暂存').click()
  await review(page, { expected: [target.name, 'catalog.import'], privateText: file })
  await panel.getByText(/摘要核验通过/).waitFor()
  await panel.getByLabel('快照来源').selectOption(source)
  await button(panel, '预演快照导入').click()
  await review(page, { cancel: true, expected: [target.name, 'catalog.import'], privateText: file })
  await panel.getByText(/摘要核验通过/).waitFor()
  await button(panel, '预演快照导入').click()
  await review(page, { expected: [target.name, 'catalog.import'], privateText: file })
  await panel.getByText(/新增 1 项 .*已核实 1 项/).waitFor()
  await panel.getByText(/摘要核验通过/).waitFor({ state: 'hidden' })
}

function assigned(host) {
  const store = 'data/providers/providers.sqlite3'
  if (!existsSync(join(host.state, store))) return []
  return inspect(host, store, 'SELECT data FROM providers WHERE assigned = 1').map(row => JSON.parse(row.data))
}

export async function verifyReceived(ctx, name, enabled) {
  const deadline = Date.now() + 16000
  while (Date.now() < deadline) {
    const item = assigned(ctx.host).find(row => row.name === name)
    if (!!item === enabled) {
      if (item) {
        assert(item.assigned && item.custody === 'hub')
        // The trust step pinned the hub's identity and certificate together.
        assert.equal(item.assigned_by, state(ctx.target, 'management.delegation.v1').destination)
        assert.equal(new URL(item.base_url).hostname, '127.0.0.1')
      }
      assert(!assigned(ctx.other.host).some(row => row.name === name))
      return item
    }
    await delay(200)
  }
  throw new Error('Timed out observing assigned provider state')
}

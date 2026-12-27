// W09/U02/U05. Two enabled packages advertise the same public services.
// A scoped grant and a default grant must remain separate on the remote host.
import assert from 'node:assert/strict'
import { networkWatch, state } from './acceptance/evidence.mjs'
import { button } from './identity-fixture.mjs'
import { activate, observe } from './package-frame-host-fixtures.mjs'
import { closeManagement, management, openPairing, pairConsoles, prepareConsole, review,
  selectPermission, switchTarget } from './pairing-fixture.mjs'
import { bind, open, registry } from './plugins-fixture.mjs'
import { example } from './packages-media.mjs'
import { active } from './packages-ui.mjs'

const mode = '所有应用的默认实例'
const scoped = 'plugins.bind:codex:default'
const pure = 'example-brief'
const mixed = 'usage-brief-ts'
const rust = 'usage-brief-rust'
const show = 'brief.show'
const help = 'brief.help'
const report = 'brief.report'
const panel = page => page.getByRole('region', { name: '目录包入口' })
const link = (page, name) => page.getByRole('navigation').getByRole('link', { name, exact: true })
const binding = (plugin, capability, app = '') => ({ plugin, capability, app, instance: 'default' })
const exact = binding(pure, show, 'codex')
const bound = (page, { capability, plugin, app }) => management(page).locator('.pm-item')
  .filter({ hasText: capability + ' → ' + plugin }).filter({ hasText: app ? app + ' / default' : mode })

function checkBindings(target, ...expected) {
  const rows = registry(target.host).bindings.filter(b => b.capability.startsWith('brief.'))
  assert.equal(rows.length, expected.length)
  assert.deepEqual(new Set(rows), new Set(expected))
}

// Observe the original request. No management call is replayed, even on failure.
async function action({ page, node }, id, trigger) {
  const [response] = await Promise.all([
    page.waitForResponse(r => new URL(r.url()).pathname === '/api/v1/management' &&
      r.request().postDataJSON().command?.action === id),
    trigger(),
  ])
  const request = response.request().postDataJSON()
  assert.equal(request.node, node)
  assert(response.ok(), id + ' failed on the target')
  const body = await response.json()
  assert.equal(body.node, node)
  return { command: request.command, result: body.result }
}

async function delegate({ page }, enabled) {
  await openPairing(page)
  await selectPermission(page, 'plugins.global', enabled)
  await button(management(page), '预览委托变更').click()
  await review(page, { expected: [scoped, 'plugins.global'] })
  await closeManagement(page)
}

async function resolve(ctx, capability, app = '', owner = null) {
  const { page } = ctx
  await open(page, '依赖视图')
  const lookup = management(page).getByRole('region', { name: '能力依赖', exact: true })
  await lookup.getByLabel('能力标识').fill(capability)
  await lookup.getByLabel('应用标识').fill(app)
  const { result } = await action(ctx, 'plugins.resolve', () => button(lookup, '查询依赖').click())
  assert.deepEqual([result.capability, result.app, result.instance, result.selected], [capability, app, 'default', owner])
  const view = lookup.getByRole('region', { name: '依赖解析结果' }).locator('.pm-note')
  if (owner) {
    assert.equal(result.via, 'binding')
    await view.getByText('选中实现　' + owner, { exact: false }).waitFor()
  } else {
    assert.equal(result.error?.code, 'ambiguous')
    assert.deepEqual(result.candidates.filter(c => c.reason === 'eligible').map(c => c.plugin).sort(), [pure, mixed])
    await view.getByText('存在多个可用实现，请核对绑定', { exact: true }).waitFor()
  }
  await closeManagement(page)
}

async function choose(page, plugin, capability) {
  await open(page, '能力绑定')
  const form = management(page)
  await form.getByLabel('能力', { exact: true }).selectOption(capability)
  await form.getByRole('checkbox', { name: mode, exact: true }).check()
  const candidates = form.getByLabel('实现', { exact: true })
  await candidates.selectOption(plugin)
  assert.deepEqual(await candidates.locator('option').evaluateAll(items =>
    items.map(item => item.value).filter(Boolean).sort()), [pure, mixed])
  return button(form, '预演绑定')
}

async function denied(page, current) {
  const preview = await choose(page, mixed, current?.capability ?? show)
  await management(page).getByText('目标未委托全局绑定权限。').waitFor()
  assert(await preview.isDisabled())
  if (current) assert(await button(bound(page, current), '解除绑定').isDisabled())
  await closeManagement(page)
}

async function change(ctx, row, remove = false) {
  const { page, target } = ctx
  const { plugin, capability, app } = row
  const id = remove ? (app ? 'plugins.unbind' : 'plugins.global_unbind') : 'plugins.bind_default'
  const item = bound(page, row)
  if (remove) await open(page, '能力绑定')
  const trigger = remove ? button(item, '解除绑定') : await choose(page, plugin, capability)
  const { command } = await action(ctx, id, () => trigger.click())
  assert.equal(command.type, 'preview')
  assert.deepEqual(command.input, remove ? row : { plugin, capability })
  const expected = [plugin, capability, registry(target.host).installed[plugin]]
  if (!remove) expected.push('影响所有应用的默认实例')
  await review(page, { expected })
  await item.waitFor({ state: remove ? 'hidden' : 'visible' })
  await closeManagement(page)
}

async function directory(ctx, ...expected) {
  const { page, node } = ctx
  for (const entry of expected) await link(page, entry.title).waitFor()
  const { result } = await action(ctx, 'plugins.pages', () => button(page, '刷新').click())
  assert.equal(result.node, node)
  assert.equal(result.truncated, false)
  assert.equal(result.entries.length, expected.length)
  for (const { plugin, capability, title } of expected) {
    const entry = result.entries.find(row => row.plugin === plugin && row.capability === capability)
    assert(entry, 'Missing directory owner for ' + capability)
    assert.deepEqual([entry.title, entry.app, entry.instance], [title, '', 'default'])
    assert.match(entry.generation, /^[0-9a-f]{64}$/)
  }
  for (const { title } of ctx.navigation) {
    if (!expected.some(entry => entry.title === title)) await link(page, title).waitFor({ state: 'hidden' })
  }
  return result
}

async function query(ctx, issued, { plugin, capability, title }) {
  const { page, target } = ctx
  const { generation, sha256 } = issued.entries.find(row => row.plugin === plugin && row.capability === capability)
  await link(page, title).click()
  await panel(page).getByText([target.name, 'default', capability].join(' · '), { exact: true }).waitFor()
  const area = sha256 ? page.frameLocator('iframe[sandbox="allow-scripts"]') : panel(page)
  const label = sha256 ? (plugin === pure ? '读取请求数' : '读取简报') : '查询'
  const { command, result } = await action(ctx, 'plugins.page_read', () => button(area, label).click())
  assert.deepEqual(command.input, { ...binding(plugin, capability), generation, epoch: issued.epoch,
    query: capability, input: {} })
  if (capability === show) {
    assert.deepEqual(result, plugin === pure ? { requests: 0 } : { requests: 0, quota_percent: null })
    await area.getByText('0', { exact: true }).waitFor()
  } else {
    const expected = capability === report ? /已保存 0 次请求/ :
      plugin === pure ? /brief.show reads the saved request count/ : /简报只读已保存的账本/
    assert.match(result.message, expected)
    await area.getByText(expected).waitFor()
  }
}

async function withdrawn(page) {
  await page.getByText('该入口在当前节点不可用', { exact: true }).waitFor()
  assert.equal(await panel(page).count(), 0)
  assert.equal(await page.locator('iframe').count(), 0)
}

async function exercise(hub, target) {
  const { page } = hub
  const previous = registry(hub.host)
  const commands = observe(page)
  await pairConsoles(hub, target, ['plugins.read', 'plugins.pages', 'plugins.upload',
    'plugins.package_install', 'plugins.lifecycle', scoped])
  await switchTarget(page, target.name)
  const packages = [example('cordis-minimal'), example('usage-brief')]
  const navigation = packages.flatMap(item => item.manifest.navigation)
  const ctx = { page, target, navigation, node: state(target, 'identity').id }
  const entry = (owner, id) => navigation.find(e => e.plugin === owner && e.capability === id)
  const first = entry(pure, show)
  const second = entry(mixed, show)
  const reader = entry(rust, report)
  console.log('[packages] Enable competing script services and verify the unresolved menu')
  for (const item of packages) await activate({ page, host: target.host }, item)
  for (const item of packages) {
    const saved = active(target.host, item)
    for (const { manifest } of item.manifest.components) {
      assert.deepEqual(manifest.apps ?? [], [])
      assert(!saved.disabled.includes(manifest.id))
    }
  }
  checkBindings(target)
  for (const capability of [show, help]) await resolve(ctx, capability)
  await directory(ctx)
  console.log('[packages] The exact Codex grant cannot select a default directory provider')
  await open(page, '能力绑定')
  await bind(page, { manifest: { id: pure }, sha256: registry(target.host).installed[pure] }, 'codex', 'default', show)
  await closeManagement(page)
  await denied(page)
  checkBindings(target, exact)
  await directory(ctx)

  console.log('[packages] Delegate default binding and select different owners for show and help')
  await delegate(target, true)
  await change(ctx, binding(pure, show))
  await change(ctx, binding(mixed, help))
  checkBindings(target, exact, binding(pure, show), binding(mixed, help))
  const split = await directory(ctx, first, entry(mixed, help), reader)
  await query(ctx, split, entry(mixed, help))
  await query(ctx, split, first)

  console.log('[packages] Switch the mounted page, then read the mixed script and Rust consumer')
  await change(ctx, binding(mixed, show))
  await withdrawn(page)
  checkBindings(target, exact, binding(mixed, show), binding(mixed, help))
  await resolve(ctx, show, 'codex', pure)
  await resolve(ctx, show, '', mixed)
  const switched = await directory(ctx, second, entry(mixed, help), reader)
  assert(!switched.entries.some(e => split.entries.some(old => old.generation === e.generation)))
  await query(ctx, switched, reader)
  await query(ctx, switched, second)
  await change(ctx, binding(mixed, show), true)
  await withdrawn(page)
  checkBindings(target, exact, binding(mixed, help))
  await directory(ctx, entry(mixed, help))

  console.log('[packages] Switch help independently and reject global unbinding after revocation')
  await change(ctx, binding(pure, help))
  checkBindings(target, exact, binding(pure, help))
  await query(ctx, await directory(ctx, entry(pure, help)), entry(pure, help))
  await delegate(target, false)
  await denied(page, binding(pure, help))
  checkBindings(target, exact, binding(pure, help))
  await delegate(target, true)
  await change(ctx, binding(pure, help), true)
  await withdrawn(page)
  checkBindings(target, exact)
  await directory(ctx)
  await delegate(target, false)
  await denied(page)
  await change(ctx, exact, true)
  checkBindings(target)
  assert.deepEqual(commands, Array(5).fill(['query', 'plugins.page_read']))
  const records = state(target, 'management.operations.v1').map(entry => entry.record)
    .filter(row => row.action.startsWith('plugins.') && row.action.includes('bind'))
  assert.deepEqual(records.map(row => row.action), ['bind', 'bind_default', 'bind_default', 'bind_default',
    'global_unbind', 'bind_default', 'global_unbind', 'unbind'].map(name => 'plugins.' + name))
  assert(records.every(row => row.state === 'succeeded'))
  assert.deepEqual(registry(hub.host), previous)
}

export async function coexist(hub, context, env) {
  const target = await prepareConsole(context, { name: 'Coexist target', role: 'node', env })
  const network = networkWatch()
  hub.page.on('requestfailed', request => {
    if (request.resourceType() === 'fetch') network.observe(request.failure()?.errorText)
  })
  try {
    await exercise(hub, target)
  } catch (error) {
    // Never dump request data, approval tickets, page text or host paths.
    const last = state(target, 'management.operations.v1')?.at(-1)?.record
    console.error('[packages] Last target action', last?.action, last?.state, last?.error, 'network', network.recent())
    throw error
  } finally {
    await target.close()
  }
}

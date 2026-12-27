// Online enrollment solely via the visible Web console. No pair files, direct
// requests, injected browser storage or CLI operations beyond service startup.
import assert from 'node:assert/strict'
import { createServer } from 'node:net'
import { once } from 'node:events'
import { button, createHost, registerAdmin, virtualAuthenticator } from './identity-fixture.mjs'

export const management = page => page.getByRole('dialog', { name: '管理中心', exact: true })
const confirmation = page => page.getByRole('dialog', { name: '核对管理操作', exact: true })

// Reserve a nonzero address for tests that stop and restart the same hub.
export async function peerAddress() {
  const listener = createServer()
  listener.listen(0, '127.0.0.1')
  await once(listener, 'listening')
  const address = '127.0.0.1:' + listener.address().port
  listener.close()
  await once(listener, 'close')
  return address
}

export async function prepareConsole(context, { role = 'node', name = 'Node', peerListen, ...options } = {}) {
  if (role === 'hub' && peerListen === undefined) peerListen = await peerAddress()
  const host = await createHost({ ...options, role, name, peerListen })
  return attachConsole(context, { host, name, peerListen })
}

export async function attachConsole(context, { host, name, peerListen }) {
  let page
  async function close() {
    try { await page?.close() } finally { await host.close() }
  }
  try {
    page = await context.newPage()
    page.setDefaultTimeout(15_000)
    await virtualAuthenticator(page)
    await registerAdmin(page, host, { name: 'Operator ' + name, label: 'Passkey ' + name })
    return { page, host, name, peerListen, close }
  } catch (error) {
    await close()
    throw error
  }
}

export async function openPairing(page) {
  await page.bringToFront()
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), '配对与委托').click()
  await management(page).getByRole('region', { name: '本机身份' }).waitFor()
}

export async function closeManagement(page) {
  await button(management(page), '关闭').click()
  await management(page).waitFor({ state: 'hidden' })
}

export async function review(page, { cancel = false, expected = [], privateText } = {}) {
  const modal = confirmation(page)
  await modal.waitFor()
  const text = await modal.innerText()
  for (const value of expected) assert(text.includes(value), 'A reviewed target or permission was missing')
  if (privateText) assert(!text.includes(privateText), 'Invitation leaked into review')
  if (cancel) {
    await button(modal, '取消预演').click()
  } else {
    const confirm = button(modal, '确认执行')
    const verify = button(modal, '再次验证')
    if (await verify.isVisible()) {
      assert(await confirm.isDisabled(), 'Approval must wait for verification')
      await verify.click()
      await verify.waitFor({ state: 'hidden' })
    }
    await confirm.click()
  }
  await modal.waitFor({ state: 'hidden' })
}

export async function switchTarget(page, name) {
  await page.bringToFront()
  if (await management(page).isVisible()) await closeManagement(page)
  await page.getByRole('button', { name: /^切换节点，当前 / }).click()
  const selector = page.getByRole('dialog', { name: '切换节点' })
  const label = page.getByText(name, { exact: true }).or(page.getByText(name + ' · 本机', { exact: true }))
  await selector.getByRole('button').filter({ has: label }).click()
  await button(page, '切换节点，当前 ' + name).waitFor()
}

export async function issueInvitation(page) {
  await openPairing(page)
  const panel = management(page)
  await button(panel, '创建邀请').click()
  await review(page)
  const input = panel.getByLabel('一次性邀请码', { exact: true })
  await input.waitFor()
  assert.equal(await input.getAttribute('type'), 'password')
  return input.inputValue()
}

export async function selectPermission(page, scope, checked = true) {
  assert(/^[a-z0-9._-]+(?::[a-z0-9._-]+){0,2}$/i.test(scope), 'Expected one action or scoped permission')
  const [permission, app, instance] = scope.split(':')
  const panel = management(page)
  await panel.getByText('允许中心执行的操作', { exact: true }).waitFor()
  const search = panel.getByRole('searchbox', { name: '搜索可委托的操作' })
  if (await search.isVisible()) await search.fill(permission)
  const checkbox = panel.locator('input[type=checkbox][value="' + permission + '"]')
  if (app) {
    const choice = panel.locator('.pair-choice').filter({ has: page.locator('input[value="' + permission + '"]') })
    if (checked) {
      const range = choice.locator('details').filter({
        hasText: instance ? '按应用和实例授权' : '按应用授权（全部实例）',
      })
      if (!await range.getByLabel('应用 ID').isVisible()) await range.locator('summary').click()
      await range.getByLabel('应用 ID').fill(app)
      if (instance) await range.getByLabel('实例 ID').fill(instance)
      await button(range, '添加范围').click()
    } else {
      await button(choice, '移除范围 ' + scope).click()
    }
    assert(!await checkbox.isChecked())
  } else {
    await checkbox.setChecked(checked)
  }
  if (await search.isVisible()) await search.fill('')
}

export async function requestJoin(page, code, scopes, expected = [], cancel = false) {
  await openPairing(page)
  const panel = management(page)
  await panel.getByLabel('中心邀请码', { exact: true }).fill(code).catch(() => {
    throw new Error('The invitation field is unavailable')
  })
  for (const scope of scopes) await selectPermission(page, scope)
  await button(panel, '核对中心身份').click()
  await review(page, { cancel, expected, privateText: code })
}

export async function approveNode(page, name, expected = []) {
  await page.bringToFront()
  const request = management(page).getByRole('article')
    .filter({ has: page.getByText(name, { exact: true }) })
    .filter({ has: button(page, '核准配对') })
  await button(request, '核准配对').click()
  await review(page, { expected })
}

export const peerCard = (page, name) => management(page).getByRole('article', { name, exact: true })

export async function pairConsoles(hub, node, scopes = []) {
  const code = await issueInvitation(hub.page)
  const fingerprint = page => management(page).getByRole('region', { name: '本机身份' }).locator('code').innerText()
  await requestJoin(node.page, code, scopes, [hub.name, await fingerprint(hub.page), ...scopes])
  await approveNode(hub.page, node.name, [node.name, await fingerprint(node.page), ...scopes])
  await peerCard(hub.page, node.name).getByText('在线', { exact: true }).waitFor()
  await peerCard(node.page, hub.name).getByText('在线', { exact: true }).waitFor()
  await closeManagement(hub.page)
  await closeManagement(node.page)
  return code
}

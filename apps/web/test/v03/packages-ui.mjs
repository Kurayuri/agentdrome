import assert from 'node:assert/strict'
import { button } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'
import { card, registry, switchPane } from './plugins-fixture.mjs'

export const approval = page => page.getByRole('dialog', { name: '核对管理操作' })
export const uploaded = (page, item) => management(page).getByRole('article', { name: '暂存目录包 ' + item.transport, exact: true })
export const folder = (page, name) => management(page).getByRole('article', { name: '预置目录 ' + name, exact: true })
export const installed = (page, item) => management(page).getByRole('article', { name: '目录包 ' + item.manifest.id, exact: true })
export const marker = (page, item) => installed(page, item).getByText('整包 SHA-256 ' + item.sha256, { exact: true })

export async function upload(page, item, cancel = false) {
  const panel = management(page).getByRole('region', { name: '上传目录包', exact: true })
  await panel.getByLabel('选择插件目录').setInputFiles(item.root)
  await panel.getByText('整包 SHA-256 ' + item.sha256, { exact: true }).waitFor()
  await panel.getByText('传输 SHA-256 ' + item.transport, { exact: true }).waitFor()
  await button(panel, '暂存目录包').click()
  await review(page, { expected: [item.transport, String(item.size)], cancel })
  if (!cancel) await uploaded(page, item).getByText('上传已完成').waitFor()
}

export async function inspect(page, item, location = uploaded(page, item)) {
  await button(location, '核对目录包').click()
  const report = location.getByRole('region', { name: '目录包变更' })
  await report.waitFor()
  const details = await report.innerText()
  for (const value of [item.manifest.id, item.sha256, item.manifest.minimum_host,
    ...item.manifest.components.flatMap(c => [c.entry, c.manifest.id,
      ...c.manifest.capabilities.flatMap(cap => [cap.id, ...(cap.inject || [])])]),
    ...item.manifest.resources.flatMap(r => [r.path, r.sha256]),
    ...(item.manifest.navigation || []).map(n => n.title)]) {
    assert(details.includes(value), 'Package report did not render ' + value)
  }
  return location
}

export function active(host, item) {
  const state = registry(host)
  assert.equal(state.packages[item.manifest.id].active.sha256, item.sha256)
  for (const component of item.manifest.components)
    assert.equal(state.installed[component.manifest.id], item.manifest.resources.find(r => r.path === component.entry).sha256)
  return state
}

export async function install(page, host, item, location) {
  await button(location, '预演整包安装').click()
  await review(page, { expected: [item.manifest.id, item.sha256, '默认停用'] })
  await marker(page, item).waitFor()
  const state = active(host, item)
  for (const { manifest } of item.manifest.components) {
    assert(state.disabled.includes(manifest.id))
    assert.deepEqual(state.grants[manifest.id] ?? [], [])
  }
}

export async function toggle(page, host, item, component, enable) {
  await switchPane(page, '已登记插件')
  const entry = card(page, component)
  await entry.getByText('目录包 ' + item.manifest.id, { exact: false }).waitFor()
  for (const title of ['安装插件', '更新插件', '回退插件', '卸载插件']) assert.equal(await button(entry, title).count(), 0)
  await button(entry, enable ? '启用插件' : '停用插件').click()
  await review(page, { expected: [component.manifest.id] })
  await button(entry, enable ? '停用插件' : '启用插件').waitFor()
  assert.equal(active(host, item).disabled.includes(component.manifest.id), !enable)
}

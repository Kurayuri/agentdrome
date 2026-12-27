import assert from 'node:assert/strict'
import { button } from './identity-fixture.mjs'
import { management, openPairing, pairConsoles, prepareConsole, review, selectPermission, switchTarget } from './pairing-fixture.mjs'
import { open, registry, switchPane } from './plugins-fixture.mjs'
import { example, staged } from './packages-media.mjs'
import { active, folder, inspect, install, installed, marker, upload } from './packages-ui.mjs'

export async function remote(hub, context, env) {
  const target = await prepareConsole(context, { name: 'Package target', role: 'node', env })
  try {
    const { page } = hub
    const panel = management(page)
    const preset = staged(target.host, 'node-only', 'cordis-minimal')
    const rust = example('rust-quota')
    console.log('[packages] Relay a multi-chunk package and install only on the delegated host')
    await pairConsoles(hub, target, ['plugins.read', 'plugins.upload', 'plugins.package_install'])
    await switchTarget(page, target.name)
    await open(page, '目录包')
    await upload(page, rust)
    await install(page, target.host, rust, await inspect(page, rust))
    assert.equal(await button(installed(page, rust), '预演整包卸载').count(), 0)
    assert.deepEqual(registry(hub.host).packages || {}, {})

    console.log('[packages] Changing target clears the report, reduced delegation keeps only inspection')
    await inspect(page, preset, folder(page, 'node-only'))
    await switchTarget(page, hub.name)
    await open(page, '目录包')
    await panel.getByText('当前目标未安装目录包。').waitFor()
    assert.equal(await folder(page, 'node-only').count(), 0)
    assert(!(await panel.innerText()).includes(preset.sha256))
    await openPairing(target.page)
    await selectPermission(target.page, 'plugins.upload', false)
    await selectPermission(target.page, 'plugins.package_install', false)
    await button(management(target.page), '预览委托变更').click()
    await review(target.page, { expected: ['plugins.read'] })
    await switchTarget(page, target.name)
    await open(page, '目录包')
    await marker(page, rust).waitFor()
    assert.equal(await panel.getByLabel('选择插件目录').count(), 0)
    const source = await inspect(page, preset, folder(page, 'node-only'))
    await source.getByText('目标只允许查看此目录包，尚未委托安装。').waitFor()
    assert.equal(await button(source, '预演整包安装').count(), 0)
    assert.equal(await button(installed(page, rust), '预演整包卸载').count(), 0)
    assert.deepEqual(Object.keys(active(target.host, rust).packages), [rust.manifest.id])
  } finally {
    await target.close()
  }
}

export async function legacy({ page }) {
  console.log('[packages] Older targets keep single-file delivery and do not offer package actions')
  await open(page, '目录包')
  const panel = management(page)
  await panel.getByText(/目标未提供目录包管理/).waitFor()
  assert.equal(await panel.getByLabel('选择插件目录').count(), 0)
  await switchPane(page, '安装与更新')
  await panel.getByLabel('选择 v1 程序').waitFor()
}

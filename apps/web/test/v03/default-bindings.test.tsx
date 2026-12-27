// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { Host } from '../../src/contracts'
import { ControlContext, type Action, type Control } from '../../src/management/control'
import { Bindings } from '../../src/management/plugins/Bindings'
import type { Capability, Inventory, Plugin } from '../../src/management/plugins/model'

afterEach(cleanup)
const node: Host = { id: 'node', name: '远端', role: 'node', online: true, last_seen: 0 }
const capability: Capability = {
  id: 'brief.show', version: 1, scope: 'target', visibility: 'public', effect: 'read', bindable: true,
}
const marked = { ...capability, default_bindable: true }
const plugin = (id: string, fields: Partial<Plugin> = {}): Plugin => ({
  id, name: id, version: '1', status: 'ready', enabled: true, package: 'sample', execution: 'cordis',
  builtin: false, permissions: [], requires: [], grants: [], missing_grants: [], sha256: 'a'.repeat(64),
  capabilities: [marked, { ...marked, id: 'brief.help' }], apps: [], instances: [], ...fields,
})
const action: Action = {
  id: 'plugins.bind_default', title: '所有应用的默认实例', permission: 'plugins.global', allowed: true,
  risk: 'privileged', cancel: 'preview', scoped: false, version: 1, minimum_host: '0.3.0', local_only: false,
}
const saved = { app: '', instance: 'default', plugin: 'mixed', capability: capability.id }
const data: Inventory = {
  generation: 5, pending: [], suites: [], bindings: [saved],
  plugins: [plugin('mixed'), plugin('minimal'), plugin('legacy', { capabilities: [capability] }),
    plugin('inactive', { enabled: false, status: 'disabled' }), plugin('failed', { status: 'failed' }),
    plugin('app-only', { apps: ['codex'] }), plugin('night', { instances: ['night'] })],
}
const choose = (label: string, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } })
const globalMode = () => screen.getByRole('checkbox', { name: '所有应用的默认实例' }) as HTMLInputElement
const submit = () => screen.getByRole('button', { name: '预演绑定' }) as HTMLButtonElement
const implementation = () => screen.getByLabelText('实现') as HTMLSelectElement

function view(scopes?: string[], inventory = data, defaults: Action[] = [action]) {
  const actions: Action[] = [
    { ...action, id: 'plugins.bind', permission: 'plugins.bind', scoped: true },
    { ...action, id: 'plugins.global_unbind' }, ...defaults,
  ]
  const preview = vi.fn(async () => {})
  const control: Control = {
    node, local: { ...node, id: 'center' }, scopes, actions, preview, epoch: 0, refresh() {},
    allowed: id => actions.some(a => a.id === id && a.allowed),
    query: async () => { throw new Error('Unexpected query') },
    request: async () => { throw new Error('Unexpected request') },
  }
  const editor = (value: Inventory) => <ControlContext.Provider value={control}>
    <Bindings data={value} />
  </ControlContext.Provider>
  const { rerender } = render(editor(inventory))
  choose('能力', capability.id)
  return { preview, update: (value: Inventory) => rerender(editor(value)) }
}

it('keeps an ordinary default instance binding distinct from the explicit all-app choice', () => {
  const { preview } = view(['plugins.bind:codex:default', 'plugins.global'])
  expect(globalMode().checked).toBe(false)
  choose('实现', 'mixed')
  fireEvent.click(submit())
  expect(preview.mock.calls).toEqual([['plugins.bind', { ...saved, app: 'codex' }]])
  fireEvent.click(globalMode())
  expect(screen.queryByLabelText('应用标识')).toBeNull()
  expect(screen.queryByLabelText('实例标识')).toBeNull()
  expect(screen.getByText(/所有应用的 default 实例.*具体应用.*优先/)).toBeTruthy()
  expect(implementation().value).toBe('')
  expect(submit().disabled).toBe(true)
  expect(Array.from(implementation().options, option => option.value)).toEqual(['', 'mixed', 'minimal'])
  choose('实现', 'minimal')
  fireEvent.click(submit())
  expect(preview).toHaveBeenLastCalledWith('plugins.bind_default', { plugin: 'minimal', capability: capability.id })
  choose('能力', 'brief.help')
  expect(globalMode().checked).toBe(false)
  expect(implementation().value).toBe('')
  expect(submit().disabled).toBe(true)
})

it('does not infer global approval from a normal binding delegation', () => {
  for (const permissions of [['plugins.bind'], ['plugins.bind:codex:default'], ['plugins.bind:codex']]) {
    const { preview } = view(permissions)
    fireEvent.click(globalMode())
    choose('实现', 'mixed')
    expect(screen.getByText('目标未委托全局绑定权限。')).toBeTruthy()
    expect(submit().disabled).toBe(true)
    fireEvent.click(submit())
    fireEvent.click(screen.getByRole('button', { name: '解除绑定' }))
    expect(preview).not.toHaveBeenCalled()
    cleanup()
  }
})

it('uses the exact stored row to remove the default binding and preserves the ordinary target', () => {
  const { preview } = view(['plugins.global'])
  choose('应用标识', 'agy')
  choose('实例标识', 'night')
  fireEvent.click(globalMode())
  choose('实现', 'mixed')
  fireEvent.click(submit())
  fireEvent.click(screen.getByRole('button', { name: '解除绑定' }))
  expect(preview.mock.calls).toEqual([
    ['plugins.bind_default', { plugin: 'mixed', capability: capability.id }], ['plugins.global_unbind', saved],
  ])
  fireEvent.click(globalMode())
  expect((screen.getByLabelText('应用标识') as HTMLInputElement).value).toBe('agy')
  expect((screen.getByLabelText('实例标识') as HTMLInputElement).value).toBe('night')
  expect(implementation().value).toBe('')
  choose('实现', 'mixed')
  expect(submit().disabled).toBe(true)
})

it('hides the mode from older targets and discards a selection when eligibility disappears', () => {
  const { preview, update } = view()
  fireEvent.click(globalMode())
  choose('实现', 'mixed')
  expect(submit().disabled).toBe(false)
  for (const flag of [undefined, false, 'true', 1]) {
    const item = { ...capability, default_bindable: flag } as Capability
    update({ ...data, plugins: [plugin('mixed', { capabilities: [item] })] })
    expect(screen.queryByRole('checkbox')).toBeNull()
    expect(implementation().value).toBe('')
    fireEvent.click(submit())
    expect(preview).not.toHaveBeenCalled()
  }
  update(data)
  expect(globalMode().checked).toBe(false)
  expect(submit().disabled).toBe(true)
})

it('requires the target to advertise the privileged global action and grant it', () => {
  for (const defaults of [[], [action, action], [{ ...action, version: 2 }], [{ ...action, scoped: true }],
    [{ ...action, permission: 'plugins.bind' }], [{ ...action, risk: 'read' as const }]]) {
    view(undefined, data, defaults)
    expect(screen.queryByRole('checkbox')).toBeNull()
    cleanup()
  }
  const { preview } = view(['plugins.global'], data, [{ ...action, allowed: false }])
  fireEvent.click(globalMode())
  choose('实现', 'mixed')
  expect(submit().disabled).toBe(true)
  fireEvent.click(submit())
  expect(preview).not.toHaveBeenCalled()
})

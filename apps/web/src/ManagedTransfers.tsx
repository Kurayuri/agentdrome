import { appName, bindingGroup, findAction, type Binding, type Snapshot } from './contracts'
import { useDashboard } from './dashboard'
import { Panel } from './ui'

// A normal unbind must not direct a launch back to a stale profile index.
export function pinnedSelection(snapshot: Snapshot, binding: Binding) {
  const group = bindingGroup(snapshot, binding.capability)
  const owner = group?.target_owners?.[binding.app]
  return group?.scope === 'target' && owner !== undefined && owner !== binding.plugin
}

const endpoints = ['managed.export', 'managed.restore']
const identifier = /^[a-zA-Z0-9][-a-zA-Z0-9._]{0,95}$/

// The transfer protocol is CLI-only. Offer a local preview command without
// retrieving a snapshot, reading any project path, or guessing a remote home.
export function ManagedTransfers() {
  const { snapshot, actions, local } = useDashboard()
  const group = bindingGroup(snapshot, 'provider.activate')
  if (local.id !== snapshot.node.id || !snapshot.node.online || !group?.target_owners) return null

  const rows = Object.entries(group.target_owners).flatMap(([app, initial]) => {
    const from = findAction(actions, 'provider.activate', app)?.plugin
    if (!initial || !from || !identifier.test(from) || !['codex', 'agy'].includes(app)) return []
    const native = snapshot.plugins.find((p) => p.builtin && p.manifest.id === initial)
    if (
      !native ||
      snapshot.bindings.some(
        (binding) =>
          group.members.includes(binding.capability) &&
          (!binding.app || (binding.app === app && binding.plugin !== from)),
      )
    )
      return []
    const available = snapshot.plugins.filter(
      ({ manifest: m }) =>
        m.apps.length === 1 &&
        m.apps[0] === app &&
        m.instances.length === native.manifest.instances.length &&
        native.manifest.instances.every((instance) => m.instances.includes(instance)) &&
        identifier.test(m.id) &&
        group.members.every((id) => m.capabilities.some((c) => c.id === id)) &&
        endpoints.every((id) => m.capabilities.some((c) => c.id === id && c.visibility === 'private')) &&
        (m.id === initial ||
          m.capabilities.every((c) => endpoints.includes(c.id) || group.members.includes(c.id))),
    )
    if (!available.some((p) => p.manifest.id === from)) return []
    return available.flatMap(({ manifest, status }) => {
      const to = manifest.id
      if (to === from || status !== (to === initial ? 'ready' : 'disabled')) return []
      return [
        <div key={app + '/' + to} className="plugin">
          <strong>
            {appName(app)} · {from} → {to}
          </strong>
          <code>
            agentdrome plugin replace {from} {to} --group managed --app {app}
          </code>
        </div>,
      ]
    })
  })
  if (!rows.length) return null
  return (
    <Panel title="受管选择迁移">
      <p className="panel-note">
        在目标机终端指定当前数据目录，预演默认选择、具名实例、备份和来源索引的整体迁移。登录与会话目录保持原位。
        核对两端和覆盖范围后，用返回的 plan_sha256 确认。回退也需要重新预演。
      </p>
      {rows}
    </Panel>
  )
}

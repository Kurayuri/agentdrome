import { findAction, record, type Action, type Plugin } from '../contracts'
import type { Dashboard } from '../dashboard'

export interface Layout {
  version: 1
  direction: 'accounts-first' | 'devices-first'
  connections: 'curve' | 'step'
  palette: 'indigo' | 'teal'
  order: 'appearance' | 'most-assigned'
}

// No field selection, text, selectors, colors, image or script URLs. Future
// versions must be understood in full; accepting unknown fields is unsafe.
export function parseLayout(data: unknown): Layout | undefined {
  const keys = ['connections', 'direction', 'order', 'palette', 'version']
  if (!record(data) || Object.keys(data).length !== keys.length || !keys.every((k) => Object.hasOwn(data, k))) return
  const { version, direction, connections, palette, order } = data
  if (version !== 1 || (direction !== 'accounts-first' && direction !== 'devices-first') ||
      (connections !== 'curve' && connections !== 'step') ||
      (palette !== 'indigo' && palette !== 'teal') ||
      (order !== 'appearance' && order !== 'most-assigned')) return
  return { version, direction, connections, palette, order }
}

function readProvider(plugins: Plugin[], action: Action | undefined, allowPublic = false) {
  if (!action || action.app || action.instance !== 'default' ||
      action.capability.effect !== 'read' || action.capability.version !== 1) return
  const visibility = action.capability.visibility
  if (visibility !== 'local' && !(allowPublic && visibility === 'public')) return
  const entries = plugins.filter((p) => p.manifest.id === action.plugin)
  const item = entries[0]
  if (entries.length !== 1 || !item.enabled || item.status !== 'ready' ||
      item.manifest.protocol !== 1 || !label(item.manifest.version) || item.missing_grants?.length ||
      !item.manifest.capabilities.includes(action.capability)) return
  return item
}

const label = (value: unknown) => typeof value === 'string' && /^[a-zA-Z0-9._+-]{1,96}$/.test(value)

export function layoutSource({ local, snapshot, actions }: Pick<Dashboard, 'local' | 'snapshot' | 'actions'>) {
  const { node, plugins, bindings } = snapshot
  if (local.role !== 'hub' || !local.online || node.role !== 'hub' || node.id !== local.id ||
      !node.online || snapshot.supports_expected_plugin !== true || !label(snapshot.host_version)) return
  const query = findAction(actions, 'account.topology')
  const source = readProvider(plugins, query)
  const action = findAction(actions, 'topology.layout')
  const plugin = readProvider(plugins, action)
  if (!source || !action || !plugin || action.capability.presentation !== 'topology') return
  // When the account plugin builds its graph from a separate provider catalog,
  // a directory change must also end consent before the next assignment read.
  const needsCatalog = source.manifest.requires.includes('provider.list')
  const directory = needsCatalog ? readProvider(plugins, findAction(actions, 'provider.list'), true) : undefined
  if (needsCatalog && !directory) return
  const { manifest } = plugin
  if (manifest.capabilities.length !== 1 || manifest.apps.length || manifest.instances.length ||
      manifest.requires.length || manifest.permissions.length || plugin.grants?.length ||
      !label(manifest.id)) return
  const input = action.capability.input_schema
  if (!record(input) || input.type !== 'object' || input.additionalProperties !== false ||
      !record(input.properties) || Object.keys(input.properties).length ||
      !Array.isArray(input['x-host-roles']) || input['x-host-roles'].length !== 1 ||
      input['x-host-roles'][0] !== 'hub') return
  const schema = action.capability.output_schema
  if (!record(schema) || schema.type !== 'object') return
  const layout = parseLayout(schema['x-topology-view'])
  if (!layout) return
  // Host-private comparison key. Never embed this or any registry metadata
  // in the frame. Explicitly binding the previous default also ends consent.
  const relevant = bindings.filter((b) =>
    ['topology.layout', 'account.topology', 'provider.list'].includes(b.capability))
  const stamp = JSON.stringify([
    local.id, snapshot.host_version, manifest.id, manifest.version, layout,
    source.manifest.id, source.manifest.version, source.grants, relevant,
    directory?.manifest.id, directory?.manifest.version, directory?.grants,
  ])
  return { layout, stamp, label: manifest.id + ' · v' + manifest.version }
}

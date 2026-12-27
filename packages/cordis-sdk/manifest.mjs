// Static v1 checks. Loading a manifest must never evaluate the plugin.
// Full JSON Schema compilation and final policy checks belong to Rust.
import { createSDK } from './index.mjs'

const { declaration } = createSDK()
const text = value => typeof value === 'string' && value.length > 0
const object = value => value !== null && typeof value === 'object' && !Array.isArray(value)
const id = value => text(value) && /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$/.test(value)
const label = value => text(value) && value.trim() === value && [...value].length <= 32
  && !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(value)

function check(valid, field) {
  if (!valid) throw new Error('Invalid v1 manifest field ' + field)
}

function fields(row, names, field) {
  check(object(row) && Object.keys(row).every(name => names.includes(name)), field)
}

function navigation(entries, capabilities) {
  check(Array.isArray(entries) && entries.length <= 16, 'navigation')
  const ids = new Set()
  const groups = new Map()
  const visible = new Set(capabilities.filter(c => c.visibility !== 'private').map(c => c.id))
  for (const item of entries) {
    fields(item, ['version', 'id', 'label', 'group', 'group_label', 'icon', 'order', 'capabilities', 'view'],
      'navigation')
    check(item.version === 1 && id(item.id) && !ids.has(item.id) && id(item.icon)
      && id(item.group) && label(item.label) && (item.group_label == null || label(item.group_label))
      && (!groups.has(item.group) || groups.get(item.group) === item.group_label)
      && Number.isInteger(item.order) && item.order >= 0 && item.order <= 65535
      && (item.view == null || id(item.view)), 'navigation')
    const caps = item.capabilities
    check(Array.isArray(caps) && caps.length > 0 && caps.length <= 16 && new Set(caps).size === caps.length
      && caps.every(name => visible.has(name)), 'navigation.capabilities')
    groups.set(item.group, item.group_label)
    ids.add(item.id)
  }
}

export function validateManifest(manifest) {
  fields(manifest, ['id', 'protocol', 'name', 'version', 'description', 'capabilities',
    'requires', 'permissions', 'apps', 'instances', 'navigation'], 'manifest')
  declaration(manifest)
  check(text(manifest.name) && text(manifest.version), 'name/version')
  check(manifest.description === undefined || typeof manifest.description === 'string', 'description')
  const { permissions = [], navigation: entries = [] } = manifest
  check(Array.isArray(permissions) && permissions.every(text), 'permissions')
  for (const cap of manifest.capabilities) {
    fields(cap, ['id', 'title', 'description', 'version', 'effect', 'input_schema', 'output_schema',
      'visibility', 'resource', 'presentation', 'inject'], 'capabilities')
    check(text(cap.title), 'title')
    check(cap.visibility === undefined || ['private', 'local', 'public'].includes(cap.visibility), 'visibility')
    check(cap.resource === undefined || cap.resource === '' || id(cap.resource), 'resource')
    for (const name of ['description', 'presentation']) {
      check(cap[name] === undefined || typeof cap[name] === 'string', name)
    }
    for (const name of ['input_schema', 'output_schema']) {
      check(cap[name] === undefined || object(cap[name]), name)
    }
  }
  navigation(entries, manifest.capabilities)
}

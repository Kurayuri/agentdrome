import { useMemo, useSyncExternalStore } from 'react'
import { record } from './contracts'
import { category, topics, type Conditions, type Source, type Topic } from './notificationEvents'

const changed = 'agentdrome-notification-options'
const prefix = (node: string) => 'agentdrome.notifications.v1.' + node
const errors = new Map<string, string>()
export const thresholds = [5, 10, 15, 20, 25, 30, 40, 50]
type Options = Record<Topic, boolean> & { threshold: number }

function parse(text: string | null) {
  try {
    const value: unknown = JSON.parse(text || '{}')
    if (record(value)) return value
  } catch {
    /* Invalid preferences never opt anyone in. */
  }
  return {}
}

function options(text: string | null): Options {
  const data = parse(text)
  return {
    low: data.low === true,
    expired: data.expired === true,
    collection: data.collection === true,
    offline: data.offline === true,
    threshold:
      typeof data.threshold === 'number' && thresholds.includes(data.threshold) ? data.threshold : 20,
  }
}

export function permission(): NotificationPermission | 'unsupported' {
  if (
    window.isSecureContext === false ||
    typeof Notification !== 'function' ||
    typeof Notification.requestPermission !== 'function' ||
    !globalThis.crypto?.subtle
  )
    return 'unsupported'
  return Notification.permission
}

function load(node: string) {
  try {
    return localStorage.getItem(prefix(node)) ?? ''
  } catch {
    return null
  }
}

function subscribe(update: () => void) {
  const events = ['storage', changed, 'focus', 'pageshow']
  for (const name of events) window.addEventListener(name, update)
  return () => {
    for (const name of events) window.removeEventListener(name, update)
  }
}

export function usePreferences(node: string) {
  const text = useSyncExternalStore(subscribe, () => load(node))
  const prefs = useMemo(() => options(text), [text])
  const access = useSyncExternalStore(subscribe, permission)
  const error = useSyncExternalStore(subscribe, () => errors.get(node))
  return { prefs, access, error, blocked: text === null }
}

export function save(node: string, patch: Partial<Options>) {
  const text = JSON.stringify({ ...options(load(node)), ...patch })
  localStorage.setItem(prefix(node), text)
  if (load(node) !== text) throw new Error('本浏览器未保存提醒设置。')
  errors.delete(node)
  window.dispatchEvent(new Event(changed))
}

// Persist only opaque condition identities. Raw account, grant, job and
// quota details must not end up in browser storage or the desktop tray.
async function digest(key: string) {
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(key))
  return Array.from(new Uint8Array(bytes), (n) => n.toString(16).padStart(2, '0')).join('')
}

function body(source: Source, count: number, threshold: number) {
  switch (source) {
    case 'quota':
      return count + ' 项本机额度在采样时剩余不超过 ' + threshold + '%。请在用量与配额中核对账号。'
    case 'auth':
      return count + ' 项配额查询报告授权失效。请在本机核实登录。'
    case 'grants':
      return count + ' 项中心授权已到期。请查看账号与供应商。'
    case 'jobs':
      return count + ' 项本机采集失败或部分完成。请查看定时采集记录。'
    case 'nodes':
      return count + ' 个配对节点已离线。请查看节点管理。'
  }
}

export async function deliver(
  node: string,
  source: Source,
  data: Conditions,
  at: number,
  threshold: number,
  cancelled: () => boolean,
) {
  const topic = category[source]
  const key = prefix(node) + '.' + source
  try {
    const entries = await Promise.all(
      [...data].map(async ([id, state]) => [await digest(id), state] as const),
    )
    function check() {
      // Recheck all opt-ins after any async work, including a cross-tab lock.
      const prefs = options(load(node))
      if (
        cancelled() ||
        errors.has(node) ||
        permission() !== 'granted' ||
        !prefs[topic] ||
        (topic === 'low' && threshold !== prefs.threshold)
      )
        return
      const last = parse(localStorage.getItem(key))
      if (typeof last.at === 'number' && last.at > at) return
      const active = new Set(Array.isArray(last.active) ? last.active : [])
      const next: string[] = []
      let count = 0
      for (const [id, state] of entries) {
        if (state === true && !active.has(id)) count++
        if (state === true || (state === null && active.has(id))) next.push(id)
      }
      if (count) {
        new Notification('Agentdrome · ' + topics[topic], {
          body: body(source, count, threshold),
          tag: 'agentdrome.' + source,
        })
      }
      localStorage.setItem(key, JSON.stringify({ at, active: next }))
    }
    if (navigator.locks) await navigator.locks.request(key, check)
    else check()
  } catch {
    if (cancelled()) return
    errors.set(node, '本浏览器无法显示或保存桌面提醒，已暂停提醒。请检查通知权限和站点存储。')
    window.dispatchEvent(new Event(changed))
  }
}

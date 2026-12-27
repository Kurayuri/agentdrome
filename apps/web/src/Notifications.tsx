import { useEffect, useMemo, useRef, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import type { Api } from './api'
import { discover, findAction, record, type Action, type Snapshot } from './contracts'
import { topologyKey, useDashboard } from './dashboard'
import type { QuotaReport, Sample } from './quota'
import {
  category,
  grantConditions,
  jobConditions,
  peerConditions,
  quotaConditions,
  topics,
  type Conditions,
  type Source,
  type Topic,
} from './notificationEvents'
import { deliver, permission, save, thresholds, usePreferences } from './notificationStore'
import { Notice, Panel } from './ui'

const labels = {
  unsupported: '当前浏览器或页面环境不支持桌面通知。请使用支持此功能的桌面浏览器和本机安全地址。',
  denied: '浏览器已阻止通知。请在浏览器的站点设置中允许通知。',
  default: '首次开启时，浏览器会请求通知权限。',
  granted: '浏览器已允许通知。',
}
const hints: Record<Topic, string> = {
  low: '按额度池判断本机最近一小时内的成功读数，跳过已重置的窗口和无法计算比例的余额。',
  expired: '本机最近一小时内有配额目标报告授权失效，或本机中心托管的节点授权已到期。',
  collection: '本机定时用量或配额采集失败、部分完成。',
  offline: '本机快照中的配对节点处于离线状态。',
}

function readable(actions: Action[], id: string) {
  const action = findAction(actions, id)
  return action?.capability.effect === 'read' ? action : undefined
}

export function NotificationSettings() {
  const { local, snapshot, actions } = useDashboard()
  const { prefs, access, error, blocked } = usePreferences(local.id)
  const [busy, setBusy] = useState(false)
  const [issue, setIssue] = useState('')
  const lifetime = useRef(0)
  useEffect(
    () => () => {
      lifetime.current++
    },
    [local.id],
  )
  if (local.id !== snapshot.node.id) return null
  const quota = readable(actions, 'telemetry.quota_status')
  const grants = local.role === 'hub' && readable(actions, 'account.topology')
  const unavailable = { low: !quota, expired: !quota && !grants, collection: false, offline: false }

  async function update(patch: Parameters<typeof save>[1], enable = false) {
    const attempt = lifetime.current
    setIssue('')
    setBusy(true)
    try {
      // Never prompt during mounting, polling, a login or a node change.
      if (enable && permission() === 'default') await Notification.requestPermission()
      if (attempt !== lifetime.current) return
      if (enable && permission() !== 'granted') {
        setIssue('没有获得通知权限，未开启新的提醒。')
        return
      }
      save(local.id, patch)
    } catch {
      if (attempt === lifetime.current) setIssue('无法保存提醒设置，请检查浏览器通知权限和站点存储。')
    } finally {
      if (attempt === lifetime.current) setBusy(false)
    }
  }

  return (
    <Panel title="桌面提醒" extra={<small>当前浏览器 · 本机</small>}>
      <div className="local-form">
        <p className="helper">
          逐项开启后，提醒仅在本机控制台页面打开且已登录时随数据刷新。浏览器暂停页面时可能延迟。
          配额提醒依据采样时的账号，切换登录后请核对最新观测。
          同一问题恢复前只提醒一次。不会触发配额查询、模型请求或向外部发送消息。
        </p>
        {blocked ? (
          <Notice>浏览器已阻止站点存储，无法启用提醒。</Notice>
        ) : (
          <p className="helper">{labels[access]}</p>
        )}
        {(issue || error) && <Notice>{issue || error}</Notice>}
        <fieldset className="local-fields" disabled={busy || blocked}>
          {(Object.keys(topics) as Topic[]).map((topic) => (
            <label className="check-field" key={topic}>
              <input
                type="checkbox"
                aria-label={topics[topic]}
                checked={prefs[topic]}
                disabled={
                  !prefs[topic] && (unavailable[topic] || access === 'unsupported' || access === 'denied')
                }
                onChange={(e) => void update({ [topic]: e.target.checked }, e.target.checked)}
              />
              <span className="stack">
                {topics[topic]}
                <small>{unavailable[topic] ? '当前节点未提供对应的本机只读能力。' : hints[topic]}</small>
              </span>
            </label>
          ))}
        </fieldset>
        {prefs.low && (
          <label className="field">
            剩余额度提醒阈值
            <select
              disabled={busy || blocked}
              value={prefs.threshold}
              onChange={(e) => void update({ threshold: Number(e.target.value) })}
            >
              {thresholds.map((n) => (
                <option key={n} value={n}>
                  {n}%
                </option>
              ))}
            </select>
          </label>
        )}
        {(access === 'default' || error) && (Object.keys(topics) as Topic[]).some((key) => prefs[key]) && (
          <button
            type="button"
            className="btn small"
            disabled={busy || blocked}
            onClick={() => void update({}, true)}
          >
            恢复桌面提醒
          </button>
        )}
      </div>
    </Panel>
  )
}

async function quotaSamples(api: Api, node: string, action: Action, signal: AbortSignal) {
  const items: Sample[] = []
  const targets = new Set<string>()
  let total: number | undefined
  for (;;) {
    const page = await api.read<QuotaReport>(node, action, { node, offset: items.length, limit: 500 }, signal)
    if (
      !Array.isArray(page.items) ||
      typeof page.has_more !== 'boolean' ||
      (page.total !== undefined && !Number.isSafeInteger(page.total)) ||
      (total !== undefined && total !== page.total)
    )
      throw new Error('配额目录已变化')
    total ??= page.total
    for (const row of page.items) {
      if (row?.node !== node || !row.app || !row.target_v2?.id || !row.target_v2.revision)
        throw new Error('配额记录与本机不符')
      const key = JSON.stringify([row.app, row.target_v2.id])
      if (targets.has(key)) throw new Error('配额目录已变化')
      targets.add(key)
      items.push(row)
    }
    if (!page.has_more && (total === undefined || items.length === total)) return items
    if (
      !page.has_more ||
      !page.items.length ||
      (total !== undefined && items.length >= total) ||
      signal.aborted
    )
      throw new Error('配额状态不完整')
  }
}

type Options = ReturnType<typeof usePreferences>['prefs']

function useAlerts(node: string, source: Source, checks: Conditions | undefined, at: number, prefs: Options) {
  useEffect(() => {
    if (!checks || !prefs[category[source]]) return
    let cancelled = false
    void deliver(node, source, checks, at, prefs.threshold, () => cancelled)
    return () => {
      cancelled = true
    }
  }, [node, source, checks, at, prefs])
}

function Monitor({ api, snapshot, at, prefs }: { api: Api; snapshot: Snapshot; at: number; prefs: Options }) {
  const { id, role } = snapshot.node
  const actions = useMemo(() => discover(snapshot, true).actions, [snapshot])
  const quota = readable(actions, 'telemetry.quota_status')
  const grants = role === 'hub' ? readable(actions, 'account.topology') : undefined
  // On opt-in or a restored capability, recheck the local source even if
  // another panel left a recent result in the query cache.
  const readings = useQuery({
    queryKey: ['notifications', id, quota?.plugin, 'quota'],
    queryFn: ({ signal }) => quotaSamples(api, id, quota!, signal),
    enabled: !!quota && (prefs.low || prefs.expired),
    staleTime: 0,
  })
  const topology = useQuery({
    queryKey: topologyKey(snapshot, actions, grants),
    queryFn: ({ signal }) => snapshot.supports_expected_plugin
      ? api.read(id, grants!, {}, signal, id)
      : api.read(id, grants!, {}, signal),
    enabled: !!grants && prefs.expired,
    gcTime: 0,
    staleTime: 0,
  })
  const jobs = useQuery({
    queryKey: ['local', id, 'jobs'],
    queryFn: async ({ signal }) => {
      const reply = await api.local({ action: 'jobs' }, signal)
      if (
        reply.status !== 'ok' ||
        !record(reply.result) ||
        !Array.isArray(reply.result.latest) ||
        !Array.isArray(reply.result.history)
      )
        throw new Error('本机尚未提供任务历史。')
      return reply.result
    },
    enabled: prefs.collection,
    staleTime: 0,
  })

  const now = Math.floor(Date.now() / 1000)
  const quotaState = useMemo(
    () => readings.data && quotaConditions(readings.data, id, prefs.threshold, now),
    [id, readings.data, prefs.threshold, now],
  )
  const grantState = useMemo(() => grantConditions(topology.data), [topology.data])
  const jobState = useMemo(() => jobConditions(jobs.data), [jobs.data])
  const peers = useMemo(() => peerConditions(snapshot.nodes, id), [snapshot.nodes, id])
  const valid = !!quota && readings.isSuccess && readings.fetchStatus === 'idle'
  useAlerts(id, 'quota', valid ? quotaState?.low : undefined, readings.dataUpdatedAt, prefs)
  useAlerts(id, 'auth', valid ? quotaState?.expired : undefined, readings.dataUpdatedAt, prefs)
  useAlerts(
    id,
    'grants',
    grants && topology.isSuccess && topology.fetchStatus === 'idle' ? grantState : undefined,
    topology.dataUpdatedAt,
    prefs,
  )
  useAlerts(
    id,
    'jobs',
    jobs.isSuccess && jobs.fetchStatus === 'idle' ? jobState : undefined,
    jobs.dataUpdatedAt,
    prefs,
  )
  useAlerts(id, 'nodes', peers, at, prefs)
  return null
}

function OptIn({ api, snapshot, at }: { api: Api; snapshot: Snapshot; at: number }) {
  const { prefs, access, blocked, error } = usePreferences(snapshot.node.id)
  if (blocked || error || access !== 'granted' || !(Object.keys(topics) as Topic[]).some((key) => prefs[key]))
    return null
  return <Monitor api={api} snapshot={snapshot} at={at} prefs={prefs} />
}

export function NotificationListener({ api }: { api: Api }) {
  // Observe only the authenticated session's local snapshot cache. The
  // selected peer, including one that just disconnected, is never queried.
  const local = useQuery<Snapshot>({
    queryKey: ['snapshot'],
    queryFn: ({ signal }) => api.snapshot(undefined, signal),
    enabled: false,
  })
  if (!local.isSuccess || !local.data.node.online) return null
  return <OptIn key={local.data.node.id} api={api} snapshot={local.data} at={local.dataUpdatedAt} />
}

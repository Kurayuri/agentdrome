import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import type { Provider } from '../Accounts'
import { appName, record, type Action } from '../contracts'
import { useDashboard } from '../dashboard'
import { Notice, Pending, time } from '../ui'
import { policyName, reasonName } from './routes'
import { isStage, parseFilters } from './filterPlan'
import { FilterSummary } from './Filters'

const results: Record<string, string> = {
  pending: '进行中',
  unsubmitted: '确认未提交',
  rejected: '明确拒绝',
  success: '成功',
  failed: '失败',
  unknown: '结果未知',
  cancelled: '已取消',
  denied: '授权拒绝',
}
const pageSize = 25
const shortId = (value: unknown) =>
  typeof value === 'string' && /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i.test(value)
    ? value.slice(0, 8)
    : '—'

// Whitelist the history fields before caching. Never display plugin error text,
// arbitrary result details or historical request content.
function page(data: unknown, offset: number) {
  if (
    !record(data) ||
    !Array.isArray(data.items) ||
    data.items.length > pageSize ||
    typeof data.has_more !== 'boolean' ||
    (data.has_more && data.next_offset !== offset + pageSize)
  )
    throw new Error('invalid history')
  const items = data.items.map((entry) => {
    if (
      !record(entry) ||
      typeof entry.at !== 'number' ||
      typeof entry.provider_id !== 'string' ||
      typeof entry.provider_revision !== 'number' ||
      typeof entry.attempt_number !== 'number' ||
      typeof entry.outcome !== 'string' ||
      !Object.hasOwn(results, entry.outcome)
    )
      throw new Error('invalid history entry')
    const filters = parseFilters(entry.filters)
    const failure = entry.filter_failure
    if (!filters || (failure != null && (!isStage(failure) || !filters.some((f) => f.stage === failure))))
      throw new Error('invalid filter history')
    return {
      filters,
      failure,
      at: entry.at,
      ended: typeof entry.finished_at === 'number' ? entry.finished_at : null,
      request: shortId(entry.request_id),
      attempt: entry.attempt_number,
      provider: entry.provider_id,
      revision: entry.provider_revision,
      policy: policyName(entry.policy),
      reason: reasonName(entry.reason),
      result: failure ? '处理失败' : results[entry.outcome],
    }
  })
  return { items, more: data.has_more }
}

export function History({ action, providers }: { action: Action; providers: Provider[] }) {
  const { api, local } = useDashboard()
  const [offset, setOffset] = useState(0)
  const [open, setOpen] = useState(false)
  const query = useQuery({
    queryKey: ['read', local.id, action.plugin, 'proxy.history', action.app, action.instance, offset],
    enabled: open,
    gcTime: 0,
    refetchInterval: false,
    queryFn: async ({ signal }) =>
      page(await api.read(local.id, action, { offset, limit: pageSize }, signal), offset),
  })
  const data = query.data
  return (
    <div className="grid gap-2 border-t border-slate-200 pt-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <button type="button" className="link" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? '收起路由记录' : '查看路由记录'}
        </button>
        {open && (
          <button
            type="button"
            className="btn small"
            disabled={query.isFetching}
            onClick={() => void query.refetch()}
          >
            刷新记录
          </button>
        )}
      </div>
      {open && (
        <>
          <small>{appName(action.app)} 按尝试记录，只显示决策和结果。请求编号仅显示前八位。</small>
          {query.isError ? (
            <Notice>无法读取路由记录。</Notice>
          ) : query.isPending ? (
            <Pending />
          ) : (
            <>
              {!data?.items.length && <small>暂无路由记录</small>}
              {data?.items.map((item, index) => {
                const provider = providers.find(
                  (p) => p.app === action.app && p.id === item.provider && p.revision === item.revision,
                )
                return (
                  <div className="stack rounded-md bg-slate-50 px-3 py-2" key={index}>
                    <strong>
                      {provider?.name || shortId(item.provider)} · v{item.revision} · {item.result}
                    </strong>
                    <small>
                      {item.policy} · {item.reason}
                    </small>
                    <FilterSummary items={item.filters} failure={item.failure} />
                    <small>
                      请求 {item.request} · 第 {item.attempt} 次尝试
                    </small>
                    <small>
                      {time(item.at)}
                      {item.ended != null && ' 至 ' + time(item.ended)}
                    </small>
                  </div>
                )
              })}
            </>
          )}
          {(!!offset || data?.more) && (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <button
                type="button"
                className="btn small"
                disabled={!offset || query.isFetching}
                onClick={() => setOffset(offset - pageSize)}
              >
                上一页
              </button>
              <small>第 {offset / pageSize + 1} 页</small>
              <button
                type="button"
                className="btn small"
                disabled={!data?.more || query.isFetching}
                onClick={() => setOffset(offset + pageSize)}
              >
                下一页
              </button>
            </div>
          )}
        </>
      )}
    </div>
  )
}

import { RefreshCw } from 'lucide-react'
import { appName, findAction } from '../contracts'
import { useDashboard, type useRead } from '../dashboard'
import type { Observation } from '../quota'
import { QuotaValue } from '../QuotaPanel'
import { Badge, DataState, Panel, Table, translate } from '../ui'
import { Pages } from '../UsagePages'
import { ledgerTime } from './records'

export interface QuotaPage {
  observations: Observation[]
  has_more: boolean
}

interface Props {
  quota: ReturnType<typeof useRead<QuotaPage>>
  app: string
  current: boolean
  filtered: boolean
  nodeName: (id: string) => string
  offset: number
  onChange: (next: number) => void
}

export function QuotaHistory({ quota, app, current, filtered, nodeName, offset, onChange }: Props) {
  const { actions, launch } = useDashboard()
  const observations = quota.data?.observations ?? []
  // Legacy collection can only query the current native login. Never present
  // it as an action on a filtered account, target, or provider.
  const collect = filtered
    ? []
    : actions.filter(
        (a) =>
          a.capability.id === 'quota.collect' &&
          a.capability.effect === 'refresh' &&
          a.instance === 'default' &&
          (!app || a.app === app),
      )
  return (
    <Panel
      title="配额观测"
      extra={
        <div className="flex flex-wrap gap-2">
          {current &&
            collect.map((action) => (
              <button className="btn small" key={action.app} onClick={() => launch({ action })}>
                <RefreshCw />
                仅查 {appName(action.app)} 当前登录
              </button>
            ))}
        </div>
      }
    >
      {current && !!collect.length && (
        <p className="panel-note">
          此处仅查询当前原生登录，不写入历史。
          {collect.some((item) => findAction(actions, 'telemetry.sync', item.app)) &&
            '要写入下方历史，请在同步时勾选采集配额。'}
        </p>
      )}
      <DataState query={quota} empty={!observations.length ? '暂无配额观测' : ''}>
        <Table columns={['观测时间', '来源', '状态', '配额窗口']}>
          {observations.map((row) => (
            <tr key={JSON.stringify([row.node, row.app, row.id])}>
              <td className="mono">{ledgerTime(row.at)}</td>
              <td>
                <span className="stack">
                  <strong>
                    {appName(row.app)} · {translate(row.provider)}
                  </strong>
                  <small>{nodeName(row.node)}</small>
                  {row.target_v2 && (
                    <>
                      <small>目标 · {row.target_v2.id}</small>
                      {row.target_v2.account_ref && <small>账号 · {row.target_v2.account_ref}</small>}
                      <small title={row.target_v2.revision}>
                        修订 · {row.target_v2.revision.slice(0, 12)}
                      </small>
                    </>
                  )}
                </span>
              </td>
              <td>
                <Badge status={row.status} />
              </td>
              <td>
                {row.metrics.length ? row.metrics.map((m, i) => <QuotaValue metric={m} key={i} />) : '—'}
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
      <Pages offset={offset} more={quota.data?.has_more} onChange={onChange} />
    </Panel>
  )
}

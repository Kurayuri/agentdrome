import { useState } from 'react'
import type { Provider } from '../Accounts'
import { promptModel, sourceName } from '../applications'
import { appName, type Action, type Fields } from '../contracts'
import { useDashboard, useRead } from '../dashboard'
import { DataState, number, Panel, Table, translate } from '../ui'
import { Pages } from '../UsagePages'
import { Measurement } from './Measurement'
import { ledgerTime, money, type Detail } from './records'
import { accepts, channels } from './usage'

export interface HistoryPage {
  records: Detail[]
  has_more: boolean
}

interface Props {
  gateway: boolean
  history: ReturnType<typeof useRead<HistoryPage>>
  nodeName: (id: string) => string
  onChange: (next: number) => void
  page: Fields & { offset: number }
  reprice?: Action
}

function gatewayProviderName(row: Detail, providers?: Provider[]) {
  const meta = row.metadata_v2
  if (!meta?.provider_revision || meta.provider_ref !== row.provider) return row.provider
  // A catalog edit can reuse the ID for a different name or account.
  const match = providers?.find(
    (p) =>
      p.id === row.provider &&
      p.app === row.app &&
      !!meta.account_ref &&
      p.account_id === meta.account_ref &&
      Number.isSafeInteger(p.revision) &&
      String(p.revision) === meta.provider_revision,
  )
  return match?.name ?? `${row.provider} · 修订 ${meta.provider_revision}`
}

export function RequestHistory({ gateway, history, nodeName, onChange, page, reprice }: Props) {
  const { launch } = useDashboard()
  const [detail, setDetail] = useState<Detail>()
  const entries = history.data?.records ?? []
  const catalog = useRead<{ providers: Provider[] }>('provider.list', {}, gateway)
  const canReprice =
    reprice &&
    (!gateway || channels(reprice.capability.input_schema.properties?.channel)) &&
    accepts(reprice, page)
  return (
    <>
      <Panel
        title="请求记录"
        extra={
          reprice &&
          canReprice &&
          entries.some(
            (row) => !row.end && row.cost_kind === 'unknown' && row.metadata_v2?.tokens_known !== false,
          ) && (
            <button
              className="btn small"
              onClick={() =>
                launch({
                  action: reprice,
                  title: '补齐本页未知费用',
                  input: page,
                  fixed: true,
                })
              }
            >
              补齐本页费用
            </button>
          )
        }
      >
        {reprice && !canReprice && (
          <p className="panel-note">
            当前补价插件不支持{page.source ? '计量来源筛选' : '当前通道或筛选条件'}，已停用本页补价。
          </p>
        )}
        <DataState query={history} empty={!entries.length ? '暂无请求记录' : ''}>
          <Table
            columns={[
              '时间',
              '应用 / 节点',
              '模型 / 供应商',
              entries.some(promptModel) ? '计量总数' : '请求数',
              '输入 / 输出',
              '费用',
              '耗时 / 首 token',
              '状态码',
            ]}
          >
            {entries.map((row) => (
              <tr key={JSON.stringify([row.node, row.app, row.id])}>
                <td className="mono">
                  {ledgerTime(row.at)}
                  {row.end != null && <small className="block">按日汇总</small>}
                </td>
                <td>
                  <span className="stack">
                    <strong>{appName(row.app)}</strong>
                    <small>{nodeName(row.node)}</small>
                    {!gateway && row.source && <small title={row.source}>{sourceName(row.source)}</small>}
                    {row.account_alias && <small>{row.account_alias}</small>}
                  </span>
                </td>
                <td>
                  <span className="stack">
                    <strong>{row.model}</strong>
                    <small title={row.provider}>
                      {[
                        gateway ? gatewayProviderName(row, catalog.data?.providers) : row.provider,
                        row.effort,
                      ]
                        .filter(Boolean)
                        .join(' · ')}
                    </small>
                    {(row.tier || row.tier_source || gateway) && (
                      <small>
                        档位 {row.tier || '未知'}
                        {row.tier_source && ' · 来源 ' + translate(row.tier_source)}
                      </small>
                    )}
                  </span>
                </td>
                <td>
                  {number(row.requests)}
                  {promptModel(row) && <small className="block">提示词 × 模型</small>}
                  {row.success_count != null && (
                    <small className="block">成功 {number(row.success_count)}</small>
                  )}
                </td>
                <td>
                  {row.metadata_v2?.tokens_known === false
                    ? '未返回计量'
                    : number(row.input) + ' / ' + number(row.output)}
                  {(row.cache_read > 0 || row.cache_write > 0) && (
                    <small className="block">
                      缓存读 / 写 {number(row.cache_read)} / {number(row.cache_write)}
                    </small>
                  )}
                </td>
                <td>
                  <span className="stack" title={row.cost_usd}>
                    {money(row.cost_usd)}
                    <small>{translate(row.cost_kind)}</small>
                  </span>
                  <button className="link" onClick={() => setDetail(row)}>
                    计量明细
                  </button>
                </td>
                <td>
                  {row.avg_latency_ms != null ? (
                    <>平均 {row.avg_latency_ms} ms</>
                  ) : (
                    <>
                      {row.latency_ms != null ? row.latency_ms + ' ms' : '—'} /{' '}
                      {row.first_token_ms != null ? row.first_token_ms + ' ms' : '—'}
                    </>
                  )}
                </td>
                <td>
                  {row.status_code ?? '—'}
                  {row.metadata_v2?.outcome && (
                    <small className="block">{translate(row.metadata_v2.outcome)}</small>
                  )}
                </td>
              </tr>
            ))}
          </Table>
        </DataState>
        <Pages offset={page.offset} more={history.data?.has_more} onChange={onChange} />
      </Panel>
      {detail && <Measurement row={detail} close={() => setDetail(undefined)} />}
    </>
  )
}

import { useState } from 'react'
import { ArrowDown, ArrowUp, Plus, X } from 'lucide-react'
import type { Provider } from '../Accounts'
import { appName, type Action } from '../contracts'
import { useDashboard } from '../dashboard'
import { Notice, translate } from '../ui'
import { availablePolicies, Compare, PolicyBinding } from './Policy'
import { FilterEditor } from './Filters'
import {
  compatibleStage,
  filterReferences,
  filterTarget,
  parseFilters,
  sameFilter,
  sameFilters,
  type Filter,
} from './filterPlan'
import {
  compatible,
  emptyRow,
  initialRows,
  limit,
  pinned,
  validWeight,
  type Row,
  type Status,
} from './routes'

export function command(app: string, protocol: string) {
  return protocol === 'chat' || protocol === 'anthropic'
    ? 'agentdrome proxy exec codex -- <兼容命令>'
    : 'agentdrome launch ' + app + ' --proxy'
}

type Props = {
  status: Status
  options: Provider[]
  configure?: Action
  compare?: Action
  multiple: boolean
  grants: Filter[] | null
}

export function Editor({ status, options, configure, compare, multiple, grants }: Props) {
  const { launch, snapshot } = useDashboard()
  const { app, route, enabled, ready } = status
  const title = appName(app)
  const policies = availablePolicies(snapshot, app)
  const fixed = policies.selected === 'routing-fixed'
  const [rows, setRows] = useState(() => initialRows(route))
  const [retry, setRetry] = useState(route?.routing?.allow_retry ?? false)
  const primary = options.find((p) => p.id === rows[0].provider_id)
  const catalog = configure?.capability.input_schema?.properties?.filters
    ? parseFilters(status.available_filters, true)
    : null
  const [filters, setFilters] = useState(grants ?? [])
  const builtin =
    !!primary &&
    !!catalog &&
    filterTarget(snapshot, app, primary.protocol) &&
    (!ready ||
      route?.protocol !== primary.protocol ||
      (route.adapter.id === 'gateway' && route.adapter.digest == null))
  const grantable = filters.every(
    (item) =>
      builtin &&
      compatibleStage(item.stage, app, primary?.protocol) &&
      catalog?.some((choice) => sameFilter(item, choice)),
  )
  const ids = new Set(rows.map((row) => row.provider_id))
  const choices = rows.flatMap(({ provider_id, weight }) => {
    const provider = options.find((p) => p.id === provider_id)
    return provider && compatible(primary, provider) && validWeight(Number(weight))
      ? [{ provider, weight: Number(weight) }]
      : []
  })
  const multi = rows.length > 1
  const valid =
    grantable &&
    rows.length === choices.length &&
    ids.size === rows.length &&
    rows.length <= limit + 1 &&
    (!retry || (multi && !fixed))
  const saved = pinned(route)
  const current =
    ready &&
    valid &&
    sameFilters(filters, grants ?? []) &&
    saved.length === choices.length &&
    retry === (route?.routing?.allow_retry ?? false) &&
    saved.every(
      ({ route: r, weight }, i) =>
        r.provider_id === choices[i].provider.id &&
        r.provider_revision === choices[i].provider.revision &&
        (!multi || weight === choices[i].weight),
    )
  const free = options.some((p) => compatible(primary, p) && !ids.has(p.id))

  function update(i: number, patch: Partial<Row>) {
    setRows(rows.map((row, index) => (index === i ? { ...row, ...patch } : row)))
  }

  function move(i: number, next: number) {
    const sorted = rows.slice()
    sorted.splice(next, 0, ...sorted.splice(i, 1))
    setRows(sorted)
  }

  function change(enable: boolean) {
    if (!configure || (enable && (!valid || current || !primary || (multi && !multiple)))) return
    const input = enable
      ? {
          enabled: true,
          provider_id: rows[0].provider_id,
          ...(filters.length || grants?.length ? { filters: filterReferences(filters) } : {}),
          ...(multi || route?.routing
            ? {
                weight: multi ? choices[0].weight : 1,
                alternatives: choices
                  .slice(1)
                  .map(({ provider, weight }) => ({ provider_id: provider.id, weight })),
                allow_retry: retry,
              }
            : {}),
        }
      : { enabled: false }
    launch({
      action: configure,
      title: (enable ? (enabled ? '更新' : '启用') : '停用') + ' ' + title + ' 本机代理',
      fixed: true,
      input,
    })
  }

  const editable = !!configure && (multiple || !route?.routing) && !!grants && (!grants.length || !!catalog)
  const compareAllowed = editable || (current && ready)
  return (
    <>
      {configure && multiple && <PolicyBinding app={app} options={policies} />}
      {configure && !editable && (
        <Notice>当前版本无法保留已有的路由或处理阶段授权。请核对本机插件后再更新。</Notice>
      )}
      {editable &&
        (options.length ? (
          <>
            {rows.map(({ provider_id, weight }, i) => {
              const label = i ? '备选 ' + i : '主供应商'
              const available = options.filter(
                (p) => (!i || compatible(primary, p)) && (p.id === provider_id || !ids.has(p.id)),
              )
              const selected = available.find((p) => p.id === provider_id)
              return (
                <div key={i} className="grid min-w-0 gap-2">
                  <div className="flex items-end gap-2">
                    <label className="field min-w-0 flex-1">
                      {title + (i ? ' ' + label : ' 代理供应商')}
                      <select
                        value={provider_id}
                        className="w-full"
                        onChange={(e) => update(i, { provider_id: e.target.value })}
                      >
                        <option value="">{i ? '选择同协议、同模型的供应商' : '请选择本机供应商'}</option>
                        {provider_id && !selected && (
                          <option value={provider_id} disabled>
                            {options.find((p) => p.id === provider_id)?.name ||
                              saved.find((s) => s.route.provider_id === provider_id)?.route.name ||
                              '原供应商'}{' '}
                            · 不可用
                          </option>
                        )}
                        {available.map((p) => (
                          <option value={p.id} key={p.id}>
                            {p.name} · {translate(p.protocol)} · {p.model} · v{p.revision}
                          </option>
                        ))}
                      </select>
                    </label>
                    {multi && (
                      <label className="field w-20">
                        权重
                        <input
                          aria-label={title + ' ' + label + ' 权重'}
                          type="number"
                          min={1}
                          max={1000}
                          step={1}
                          value={weight}
                          aria-invalid={!validWeight(Number(weight))}
                          onChange={(e) => update(i, { weight: e.target.value })}
                        />
                      </label>
                    )}
                  </div>
                  {provider_id && !selected && (
                    <Notice>
                      {label}已失效或与主供应商不兼容，请重新选择{i ? '或移除' : ''}。
                    </Notice>
                  )}
                  {selected && !current && (
                    <small className="[overflow-wrap:anywhere]">{selected.base_url}</small>
                  )}
                  {i > 0 && (
                    <div className="flex flex-wrap items-center justify-end gap-1">
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label={'上移' + label}
                        disabled={i === 1}
                        onClick={() => move(i, i - 1)}
                      >
                        <ArrowUp size={15} />
                      </button>
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label={'下移' + label}
                        disabled={i === rows.length - 1}
                        onClick={() => move(i, i + 1)}
                      >
                        <ArrowDown size={15} />
                      </button>
                      <button
                        type="button"
                        className="btn small"
                        aria-label={'移除' + label}
                        onClick={() => setRows(rows.filter((_, index) => i !== index))}
                      >
                        <X size={14} />
                        移除
                      </button>
                    </div>
                  )}
                </div>
              )
            })}
            {primary && !current && <small>使用方式 · {command(app, primary.protocol)}</small>}
            {multiple && (primary || multi || retry) && (
              <>
                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    className="btn small"
                    disabled={!free || rows.length > limit}
                    onClick={() => setRows([...rows, emptyRow()])}
                  >
                    <Plus size={14} />
                    添加备选
                  </button>
                  <small>
                    {rows.length - 1} / {limit} · 仅限同协议和同模型
                  </small>
                </div>
                {multi && (
                  <small>顺序策略按主供应商和备选次序选择。权重策略接受 1 至 1000 的整数权重。</small>
                )}
                {(multi || retry) && (
                  <>
                    <label className="check-field text-sm">
                      <input
                        type="checkbox"
                        checked={retry}
                        disabled={!retry && fixed}
                        onChange={(e) => setRetry(e.target.checked)}
                      />
                      允许安全重试
                    </label>
                    <small>
                      仅在策略允许且确认未提交或明确被拒时可改用其他候选。已开始响应、可能计费、结果未知或已取消时停止。
                    </small>
                    {!multi && retry && <Notice>仅使用主供应商时请手动关闭重试。</Notice>}
                    {multi &&
                      fixed &&
                      (retry ? (
                        <Notice>固定策略不重试，请先手动关闭重试。</Notice>
                      ) : (
                        <small>
                          固定策略只将完整请求发往主供应商，可能产生费用。切换策略并重新确认后才能使用备选。
                        </small>
                      ))}
                  </>
                )}
                {route?.routing && !multi && <Notice>移除全部备选后，确认更新将改为固定供应商。</Notice>}
                {multi && !fixed && (
                  <small>每个候选都可能收到完整请求并产生费用，确认前请核对地址、账号、策略和权重。</small>
                )}
              </>
            )}
          </>
        ) : (
          <p className="helper">请先为 {title} 添加已就绪的本机 API 密钥账号和对应供应商。</p>
        ))}
      {editable && catalog && (
        <FilterEditor
          app={app}
          protocol={primary?.protocol}
          builtin={builtin}
          available={catalog}
          selected={filters}
          onChange={setFilters}
        />
      )}
      {compareAllowed && valid && compare && (
        <Compare
          key={JSON.stringify([rows, retry, choices.map((c) => c.provider.revision), status.candidates])}
          action={compare}
          status={status}
          choices={choices}
          retry={retry}
        />
      )}
      {configure && (
        <div className="flex flex-wrap gap-2">
          {editable && !!options.length && (
            <button
              type="button"
              className="btn small primary"
              disabled={!valid || current}
              onClick={() => change(true)}
            >
              {enabled ? '预览更新' : '预览启用'}
            </button>
          )}
          {enabled && (
            <button type="button" className="btn small" onClick={() => change(false)}>
              预览停用
            </button>
          )}
        </div>
      )}
    </>
  )
}

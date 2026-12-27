import { appName, record, type Action, type Reply, type Schema } from '../contracts'
import { CallerReview } from '../callers/CallerFields'
import { isPlan } from '../callers/policy'
import { ArchiveResult, archiveOperation } from '../LedgerBackups'
import { NativeLogin } from '../NativeLogin'
import { fieldName, secret } from '../fields'
import { TextDiff, isDiff } from '../projects/Diff'
import { parseFilters } from '../proxy/filterPlan'
import { FilterSummary } from '../proxy/Filters'
import { Badge, Notice, Table, time, translate } from '../ui'
import { changingCaller } from './review'

export function ActionResult({ action, reply, loginAccount }: {
  action: Action
  reply: Reply
  loginAccount: unknown
}) {
  const { id, output_schema, presentation } = action.capability
  if (changingCaller(id) && isPlan(reply.result)) return <CallerReview plan={reply.result} />
  if (archiveOperation(id)) return <ArchiveResult reply={reply} id={id} />
  if (id === 'plugin.bind' || id === 'plugin.unbind')
    return <BindingResult reply={reply} unbind={id === 'plugin.unbind'} />
  if (id === 'account.login' && reply.status === 'ok')
    return <NativeLogin action={action} guide={reply.result} accountId={loginAccount} />
  return (
    <Result
      name={id === 'proxy.configure' ? id : undefined}
      value={reply.result}
      schema={output_schema}
      view={presentation}
    />
  )
}

export function Result({
  value,
  schema,
  view,
  depth = 0,
  name = '',
}: {
  value: unknown
  schema?: Schema
  view?: string
  depth?: number
  name?: string
}) {
  if (secret(name, schema)) return <>••••••</>
  if (name === 'diff' && isDiff(value)) return <TextDiff value={value} />
  if (value == null || value === '' || depth > 8) return <>—</>
  if (Array.isArray(value)) {
    const filters = name === 'filters' && parseFilters(value)
    if (filters && filters.length) return <FilterSummary items={filters} />
    if (!value.length) return <>无</>
    if (value.every(record) && (view === 'table' || (view !== 'cards' && value.length > 1))) {
      const columns = Array.from(new Set(value.flatMap((row) => Object.keys(row))))
      return (
        <Table compact columns={columns.map((key) => fieldName(key, schema?.items?.properties?.[key]))}>
          {value.map((row, i) => (
            <tr key={i}>
              {columns.map((key) => (
                <td key={key}>
                  <Result
                    name={key}
                    value={row[key]}
                    schema={schema?.items?.properties?.[key]}
                    depth={depth + 1}
                  />
                </td>
              ))}
            </tr>
          ))}
        </Table>
      )
    }
    return (
      <div className="grid gap-2">
        {value.map((item, i) => (
          <div key={i} className={view === 'cards' ? 'result-card' : ''}>
            <Result value={item} depth={depth + 1} schema={schema?.items} />
          </div>
        ))}
      </div>
    )
  }
  if (record(value)) {
    const order = (key: string) => {
      // A proxy approval grants access to request content. Keep the scope
      // and stale-session warning above the (potentially long) route diff.
      if (name === 'proxy.configure' && key === 'message') return -1
      return ['previous', 'before'].includes(key) ? 0 : ['next', 'after'].includes(key) ? 1 : 2
    }
    const entries = Object.entries(value).sort(([a], [b]) => order(a) - order(b))
    if (!entries.length) return <>无额外信息</>
    return (
      <dl className="result">
        {entries.map(([key, item]) => {
          const property = schema?.properties?.[key]
          return (
            <div key={key} className={typeof item === 'object' && item ? 'wide' : ''}>
              <dt>{fieldName(key, property)}</dt>
              <dd>
                <Result value={item} name={key} schema={property} view={view} depth={depth + 1} />
              </dd>
            </div>
          )
        })}
      </dl>
    )
  }
  if (name === 'status' || name === 'login_status') return <Badge status={String(value)} />
  if (name === 'expires_at' && typeof value === 'number')
    return <>{new Date(value * 1000).toLocaleString('zh-CN', { hour12: false })}</>
  if (name === 'action' && ['grant', 'revoke', 'renew'].includes(String(value)))
    return <>{translate(String(value))}</>
  if (
    ['at', 'reset_at', 'last_success_at', 'retry_at', 'checked_at'].includes(name) &&
    typeof value === 'number'
  )
    return <>{time(value)}</>
  const text = String(value)
  if (name === 'app') return <>{appName(text)}</>
  return (
    <>
      {[
        'scope',
        'custody',
        'kind',
        'effect',
        'instance',
        'protocol',
        'error',
        'channel',
        'balance_method',
      ].includes(name) || typeof value === 'boolean'
        ? translate(text)
        : text}
    </>
  )
}

// The host defines shared-state groups. Show its complete expansion, including
// private members as non-interactive labels, without guessing from the manifest.
function BindingResult({ reply, unbind }: { reply: Reply; unbind: boolean }) {
  const value = reply.result
  if (
    !record(value) ||
    !Array.isArray(value.bindings) ||
    !value.bindings.length ||
    !value.bindings.every(record)
  ) {
    return <Result value={value} />
  }
  const members = value.bindings
  const replaced = Array.isArray(value.replaced) ? value.replaced.filter(record) : []
  const first = members[0]
  const common = members.every(
    (b) => b.plugin === first.plugin && b.app === first.app && b.instance === first.instance,
  )
  if (!common) return <Result value={value} />
  const missing = Array.isArray(value.missing_grants)
    ? value.missing_grants.filter((id) => typeof id === 'string')
    : []
  const action = unbind ? '解除绑定' : '绑定'
  const timing = reply.status === 'preview' ? '将' : '已'
  return (
    <>
      <div className="stack">
        <strong>
          {timing}
          {members.length > 1 ? '同时' : ''}
          {action} {members.length} 项能力
        </strong>
        {value.migrates_data === false && <p className="muted">只调整调用目标，现有数据不会迁移。</p>}
      </div>
      {record(value.review) && (
        <>
          {value.enable_on_apply === true && <p className="muted">确认时同时启用候选采集器。</p>}
          <Notice>{String(value.review.message)}</Notice>
          {record(value.review.comparison) && (
            <Result
              value={{
                records: value.review.records,
                comparison: value.review.comparison,
                deferred: value.review.deferred,
              }}
            />
          )}
        </>
      )}
      {missing.length > 0 && <Notice>以下依赖尚未授权，相关功能可能受限。{missing.join('、')}</Notice>}
      <dl className="result">
        <div>
          <dt>实现插件</dt>
          <dd>{String(first.plugin)}</dd>
        </div>
        <div>
          <dt>应用 / 实例</dt>
          <dd>
            {first.app ? appName(String(first.app)) : '全部'} /{' '}
            {first.instance ? translate(String(first.instance)) : '全部'}
          </dd>
        </div>
        <div>
          <dt>涉及能力</dt>
          <dd>{members.map((b) => String(b.capability)).join('\n')}</dd>
        </div>
        {replaced.length > 0 && (
          <div>
            <dt>{timing}替换的绑定</dt>
            <dd>
              {replaced
                .map(
                  (b) =>
                    `${b.capability} · ${b.app || '全部应用'} / ${b.instance || '全部实例'} · ${b.plugin}`,
                )
                .join('\n')}
            </dd>
          </div>
        )}
      </dl>
    </>
  )
}

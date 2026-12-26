import { TextDiff, isDiff } from './projects/Diff'
import { useEffect, useRef, useState, type FormEvent } from 'react'
import { hashKey, useQueryClient } from '@tanstack/react-query'
import { Check, CircleCheck, LoaderCircle } from 'lucide-react'
import {
  appName,
  findAction,
  projectAction,
  record,
  scope,
  type Option,
  type Reply,
  type Request,
  type Schema,
} from './contracts'
import { ApiError } from './api'
import { fieldName, multiline, readFields, safeResult, secret } from './fields'
import { useDashboard, useRead } from './dashboard'
import type { Account } from './Accounts'
import { accountChoices, accountReferences, compatibleSave, nativeApps, providerChoices } from './native/catalog'
import { authorized, nativeExtension } from './native/actions'
import { nativeResult, sameSelection } from './native/commands'
import { syncGuidance } from './UsageSync'
import { collectors } from './applications'
import { NativeLogin } from './NativeLogin'
import { DefaultLoginDialog } from './DefaultLogin'
import { CallerFields, CallerReview } from './callers/CallerFields'
import { callerAction, isPlan, matchesPlan, samePlan } from './callers/policy'
import { ArchiveResult, archiveOperation, validArchive } from './LedgerBackups'
import { MaintenanceDialog } from './ledger/MaintenanceDialog'
import { maintenanceId } from './ledger/maintenance'
import { Badge, Modal, Notice, Table, time, translate } from './ui'
import { parseFilters, reviewFilters, type Filter, type Stage } from './proxy/filterPlan'
import { FilterApproval, FilterSummary } from './proxy/Filters'

function Field({
  name,
  field,
  required,
  initial,
  options,
}: {
  name: string
  field: Schema
  required: boolean
  initial?: unknown
  options?: Option[]
}) {
  const hidden = secret(name, field)
  const value = hidden ? '' : (initial ?? field.default ?? '')
  const label = fieldName(name, field)
  const choices =
    options ?? field.enum?.map((item) => ({ value: String(item), label: name === 'app' ? appName(String(item)) : translate(String(item)) }))
  const numeric = field.type === 'integer' || field.type === 'number'
  const strings = field.type === 'array' && field.items?.type === 'string'
  const help = field.description
  if (field.type === 'boolean') {
    return (
      <label className="check-field">
        <input type="checkbox" name={name} defaultChecked={value === true} />
        {label}
      </label>
    )
  }
  if (strings && choices)
    return (
      <fieldset className="check-group">
        <legend>{label}</legend>
        {choices.map((option) => (
          <label key={option.value} className="check-field">
            <input
              name={name}
              type="checkbox"
              value={option.value}
              defaultChecked={Array.isArray(value) && value.includes(option.value)}
            />
            {option.label}
          </label>
        ))}
        {!choices.length && <small>当前没有可分配的节点</small>}
      </fieldset>
    )
  return (
    <label className="field">
      <span>
        {label}
        {required && <em> *</em>}
      </span>
      {choices ? (
        <select name={name} required={required} defaultValue={String(value)}>
          <option value="">请选择</option>
          {choices.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
      ) : multiline(name, field) ? (
        <textarea
          name={name}
          rows={8}
          required={required}
          minLength={field.minLength}
          maxLength={field.maxLength}
          autoComplete="off"
          spellCheck={false}
          defaultValue={String(value)}
        />
      ) : field.type === 'object' || field.type === 'array' ? (
        <textarea
          name={name}
          rows={strings ? 2 : 5}
          required={required}
          spellCheck={false}
          placeholder={strings ? '使用逗号或换行分隔' : 'JSON'}
          defaultValue={
            strings && Array.isArray(value)
              ? value.join(', ')
              : typeof value === 'string'
                ? value
                : JSON.stringify(value, null, 2)
          }
        />
      ) : (
        <input
          name={name}
          required={required}
          defaultValue={String(value)}
          type={hidden ? 'password' : numeric ? 'number' : field.format === 'uri' ? 'url' : 'text'}
          autoComplete={hidden ? 'new-password' : 'off'}
          spellCheck={false}
          min={field.minimum}
          max={field.maximum}
          minLength={field.minLength}
          maxLength={field.maxLength}
          step={field.type === 'number' ? 'any' : undefined}
        />
      )}
      {help && <small>{help}</small>}
    </label>
  )
}

function Result({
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

type DialogProps = { request: Request; onClose: () => void }

// Commands and the plugin list must use the same scope and receipt checks
// as local settings, even when the caller supplies fixed values.
export function ActionDialog({ request, onClose }: DialogProps) {
  if (request.action.capability.id === 'account.verify_default')
    return <DefaultLoginDialog request={request} onClose={onClose} />
  if (request.action.capability.id === 'provider.save' && !request.options?.account_id)
    return <ProviderDialog request={request} onClose={onClose} />
  return request.action.capability.id === maintenanceId ? (
    <MaintenanceDialog action={request.action} onClose={onClose} />
  ) : (
    <CapabilityDialog request={request} onClose={onClose} />
  )
}

// The command palette has no preloaded account choices. Resolve the same
// compatible accounts as the main editor, never accept an arbitrary ID.
function ProviderDialog({ request, onClose }: DialogProps) {
  const { snapshot, local } = useDashboard()
  const accounts = useRead<{ accounts: Account[] }>('account.list', {}, snapshot.node.id === local.id)
  const options = { account_id: accountReferences(accounts.data?.accounts ?? []) }
  return <CapabilityDialog request={{ ...request, options }} onClose={onClose} />
}

function CapabilityDialog({ request, onClose }: DialogProps) {
  const { api, local, actions, snapshot } = useDashboard()
  const { node, supports_expected_plugin } = snapshot
  const client = useQueryClient()
  const { action, options } = request
  const { capability } = action
  // Quick actions and the plugin page do not supply the sync panel's fixed
  // input. Never suggest querying a login on a usage-only application.
  const source = collectors(actions, action.app)
  const usageOnly = capability.id === 'telemetry.sync' && source.usage && !source.nativeQuota && !request.input
  const fixed = request.fixed || usageOnly
  const isAccount = capability.id === 'account.save'
  const localAccount = isAccount && node.id === local.id
  const project = projectAction(capability.id)
  const staleProject =
    project &&
    (node.id !== local.id ||
      !supports_expected_plugin ||
      capability.visibility !== 'local' ||
      findAction(actions, capability.id, action.app, action.instance)?.plugin !== action.plugin)
  const reauthorize =
    isAccount &&
    !!request.input?.id &&
    request.input.kind === 'api_key' &&
    request.input.status === 'unavailable'
  const checkRevision = localAccount && capability.input_schema.properties?.if_revision?.type === 'integer'
  const revision = request.input?.revision
  const [staleAccount, setStaleAccount] = useState(false)
  // Discard the credential form if a refreshed snapshot reports an owner
  // change during a CLI handover.
  const unavailableAccount =
    isAccount &&
    (staleAccount ||
      !localAccount ||
      !action.plugin ||
      capability.visibility !== 'local' ||
      capability.effect !== 'write' ||
      (checkRevision &&
        (reauthorize || revision !== undefined) &&
        !(typeof revision === 'number' && Number.isSafeInteger(revision) && revision > 0)) ||
      findAction(actions, capability.id, action.app, action.instance)?.plugin !== action.plugin)
  const changeCaller = ['caller.save', 'caller.revoke'].includes(capability.id)
  const unavailableCaller =
    changeCaller &&
    (node.id !== local.id ||
      action.plugin !== 'callers' ||
      !callerAction(actions, action.app, capability.id.slice('caller.'.length)))
  const input: Request['input'] =
    request.input ?? (capability.id === 'telemetry.sync' ? { usage: true, quota: false } : undefined)
  const isRead = capability.effect === 'read'
  const [reply, setReply] = useState<Reply>()
  const [processorGrants, setProcessorGrants] = useState<Filter[] | null>([])
  const [approved, setApproved] = useState<Stage[]>([])
  const [error, setError] = useState('')
  const [uncertain, setUncertain] = useState(false)
  const [busy, setBusy] = useState(false)
  const lock = useRef(false)
  const preview = reply?.status === 'preview'
  const done = reply?.status === 'ok'
  const pendingGrant =
    preview && (!processorGrants || processorGrants.some((item) => !approved.includes(item.stage)))
  const continuing =
    preview &&
    capability.id === 'plugin.bind' &&
    fixed &&
    record(reply.result) &&
    record(reply.result.review) &&
    reply.result.review.continuable === true &&
    reply.result.review.safe === false
  const archive = archiveOperation(capability.id)
  const blocked =
    (project && preview && record(reply.result) && reply.result.safe === false) ||
    (reply &&
      (archive
        ? !validArchive(reply, capability.id)
        : !continuing &&
          capability.id === 'plugin.bind' &&
          record(reply.result) &&
          record(reply.result.review) &&
          reply.result.review.safe === false))
  const status = reply && record(reply.result) ? reply.result.status : undefined
  const results = reply && record(reply.result) ? reply.result.results : undefined
  const quotaFailure =
    (capability.id === 'quota.query' && status !== 'ok') ||
    (['provider.probe', 'model.discover'].includes(capability.id) && status !== 'ok') ||
    (capability.id === 'telemetry.quota_refresh' &&
      (!Array.isArray(results) ||
        !results.length ||
        results.some((r) => !record(r) || !['ok', 'replayed'].includes(String(r.status)))))
  const incomplete =
    !isRead &&
    (blocked || quotaFailure || ['failed', 'partial', 'unsupported', 'unavailable'].includes(String(status)))
  const guidance = done && capability.id === 'telemetry.sync' ? syncGuidance(reply.result) : ''
  const schema = capability.input_schema
  const isLogin = capability.id === 'account.login'
  const [loginAccount, setLoginAccount] = useState<unknown>()
  const isProvider = capability.id === 'provider.save'
  const isInstance = capability.id === 'instance.save'
  const [kind, setKind] = useState(input?.kind ?? 'native')
  const [custody, setCustody] = useState(input?.custody ?? 'local')
  const [app, setApp] = useState(input?.app)
  const [accountId, setAccountId] = useState(input?.account_id)
  const [balance, setBalance] = useState(input?.balance_method ?? 'none')
  const hub = node.role === 'hub'
  const choices: Record<string, Option[] | undefined> | undefined = isProvider
    ? providerChoices(schema, options?.account_id ?? [], app, accountId)
    : isAccount
      ? { ...options, ...accountChoices(schema, app, kind, hub) }
      : options
  const extension = nativeExtension(action)
  const catalog = isProvider || isAccount
  const current = findAction(actions, capability.id, action.app, action.instance)
  const [origin] = useState({ node: node.id, local: local.id, role: node.role })
  const changedTarget = origin.node !== node.id || origin.local !== local.id || origin.role !== node.role
  // Requests keep their original form while snapshots refresh independently.
  // Host management operations have no manifest entry or selectable plugin.
  const management = !action.plugin && capability.id.startsWith('plugin.')
  const changedBinding = management ? node.id !== local.id : (
    !current || current.plugin !== action.plugin || current.app !== action.app ||
    current.capability.version !== capability.version || current.capability.effect !== capability.effect ||
    current.capability.visibility !== capability.visibility ||
    hashKey([current.capability.input_schema, current.capability.output_schema]) !==
      hashKey([schema, capability.output_schema])
  )
  const [retired, setRetired] = useState(false)
  useEffect(() => {
    if (changedTarget || changedBinding) setRetired(true)
  }, [changedTarget, changedBinding])
  const staleCatalog = catalog && (
    !current || node.id !== local.id || current.plugin !== action.plugin ||
    current.capability.effect !== 'write' || current.capability.visibility !== 'local' ||
    !nativeApps(schema).length || (isAccount && input?.id && !compatibleSave(schema, input, hub))
  )
  // Keep related fields together even when the wire schema has sorted keys.
  const order = isAccount
    ? ['id', 'name', 'app', 'kind', 'custody', 'api_key', 'nodes', 'group', 'tags']
    : isProvider
      ? ['id', 'name', 'app', 'account_id', 'protocol', 'base_url', 'balance_method', 'model']
      : isInstance
        ? ['id', 'name', 'account_id', 'project', 'args']
        : capability.id === 'pricing.save'
          ? ['model', 'tier', 'input', 'output', 'cache_read', 'cache_write']
          : []
  const rank = (key: string) => (order.includes(key) ? order.indexOf(key) : order.length)
  const fields = Object.entries(schema.properties ?? {}).sort(([a], [b]) => rank(a) - rank(b))
  const needsKey = isAccount && kind === 'api_key' && (!input?.id || input?.status !== 'ready')
  const title = request.title || capability.title || capability.id
  const detail = [node.name, node.id, scope(action), capability.id].filter(Boolean).join('  /  ')

  if (staleProject)
    return (
      <Modal title={title} detail={detail} onClose={onClose} busy={busy}>
        <div className="modal-body">
          <Notice>项目操作仅限支持版本核对的本机插件。请关闭窗口并核对节点与绑定。</Notice>
        </div>
      </Modal>
    )
  if (unavailableAccount)
    return (
      <Modal title={title} detail={detail} onClose={onClose} busy={busy}>
        <div className="modal-body">
          <Notice>本机账号库已切换或账号资料已变化，请关闭窗口并刷新后核对账号和授权。</Notice>
        </div>
      </Modal>
    )
  if (staleCatalog || (extension && !authorized(snapshot, node.id === local.id, actions, action)))
    return (
      <Modal title={title} detail={detail} onClose={onClose} busy={busy}>
        <div className="modal-body">
          <Notice>无法核对当前应用、协议或本机适配器绑定。请关闭窗口并刷新后重新确认。</Notice>
        </div>
      </Modal>
    )

  if (changedTarget || (!done && !uncertain && (changedBinding || retired)))
    return (
      <Modal title={title} detail={detail} onClose={onClose} busy={busy}>
        <div className="modal-body">
          <Notice>目标节点、插件绑定或操作定义已变化。请关闭窗口并重新打开操作。</Notice>
        </div>
      </Modal>
    )

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (lock.current || !node.online || done || uncertain || blocked || unavailableCaller || pendingGrant)
      return
    setBusy(true)
    lock.current = true
    setError('')
    try {
      let response: Reply
      let values: NonNullable<Request['input']> = {}
      if (preview && !continuing) response = await api.confirm(node.id, reply.operation_id)
      else {
        values = fixed ? (input ?? {}) : readFields(schema, new FormData(event.currentTarget))
        if (isLogin) setLoginAccount(values.account_id)
        // readFields supplies [] for absent array fields. Reauthorization must
        // never send a stale grant list, or clear labels via those defaults.
        if (reauthorize && input) {
          const { id, name, app, kind, custody } = input
          values = { id, name, app, kind, custody, api_key: values.api_key }
        }
        if (checkRevision && input?.id && revision !== undefined) values.if_revision = revision
        if (catalog && !compatibleSave(schema, values, hub, isProvider ? options?.account_id : undefined))
          throw new Error('当前账号、托管位置或协议不适用于所选应用，请重新选择。')
        response =
          (!isRead || project || extension) && supports_expected_plugin === true && node.id === local.id && !management
            ? await api.invoke(node.id, action, values, { localNode: local.id })
            : await api.invoke(node.id, action, values)
        if (capability.id === 'proxy.configure' && response.status === 'preview')
          setProcessorGrants(reviewFilters(values, response.result, action.app))
      }
      if (
        (preview && !continuing) || isRead
          ? response.status !== 'ok'
          : response.status !== 'preview' || !response.operation_id
      ) {
        throw new ApiError('未收到有效的操作回执。', 'invalid_response')
      }
      if (
        changeCaller &&
        (preview ? !samePlan(response.result, reply.result) : !matchesPlan(response.result, action, values))
      ) {
        throw new ApiError('调用方授权与提交的范围或版本不一致。', 'invalid_response')
      }
      if (extension && !sameSelection(action, response.result, values, reply?.result, request.accountRef))
        throw new ApiError('适配器回执与所选账号、实例或供应商不一致。', 'invalid_response')
      const result = safeResult(response.result, schema, capability.output_schema)
      setReply({ ...response, result: extension && !isLogin ? nativeResult(action, result, request.accountRef) : result })
      if (response.status === 'ok' && !isRead) void client.invalidateQueries()
    } catch (cause) {
      if (isAccount && cause instanceof ApiError && cause.code === 'conflict') {
        setStaleAccount(true)
        void client.invalidateQueries()
        return
      }
      const message = cause instanceof Error ? cause.message : '操作失败'
      // A confirmation is single-use. Do not replay after losing the result.
      if ((preview && !continuing) || (cause instanceof ApiError && cause.code === 'invalid_response')) {
        setUncertain(true)
        setError(
          cause instanceof ApiError && ['conflict', 'expired', 'forbidden'].includes(cause.code)
            ? message
            : message + ' 请核对节点状态和操作记录，系统不会自动重试。',
        )
        void client.invalidateQueries()
      } else setError(message)
    } finally {
      lock.current = false
      setBusy(false)
    }
  }

  const label = continuing ? '继续核对' : preview ? '确认执行' : isRead ? '查询' : '预览操作'
  return (
    <Modal title={title} detail={detail} onClose={onClose} busy={busy}>
      <form
        method="post"
        onSubmit={submit}
        autoComplete="off"
        onChange={(event) => {
          const target = event.target
          if (!(target instanceof HTMLSelectElement)) return
          if (isProvider) {
            if (target.name === 'balance_method') setBalance(target.value || 'none')
            if (target.name === 'app' || target.name === 'account_id') setBalance('none')
            if (target.name === 'app') {
              setApp(target.value)
              setAccountId(undefined)
            }
            if (target.name === 'account_id') setAccountId(target.value)
          }
          if (isAccount) {
            if (target.name === 'app') {
              setApp(target.value)
              setKind(accountChoices(schema, target.value, undefined, hub).kind[0]?.value ?? '')
              setCustody('local')
            }
            if (target.name === 'kind') {
              setKind(target.value)
              setCustody('local')
            }
            if (target.name === 'custody') setCustody(target.value)
          }
        }}
      >
        <div className="modal-body">
          {capability.description && <p className="helper">{capability.description}</p>}
          {error && <Notice>{error}</Notice>}
          {!reply && reauthorize && (
            <p className="helper">
              仅补录此账号的密钥，保留当前分组、标签和节点授权。请在预览中核对授权期限。
            </p>
          )}
          {unavailableCaller && <Notice>本机调用方授权已不可用，请关闭窗口并刷新。</Notice>}
          {!reply &&
            !unavailableCaller &&
            (fixed ? (
              isLogin && !input ? (
                <p>获取默认客户端的登录指引。</p>
              ) : (
                <Result value={input} schema={schema} />
              )
            ) : capability.id === 'caller.save' ? (
              <CallerFields app={action.app} initial={input} />
            ) : (
              fields.map(([key, field]) => {
                const editing = Boolean(input?.id)
                if (isAccount && key === 'if_revision') return null
                if (reauthorize && key !== 'api_key') {
                  return ['id', 'name', 'app', 'kind', 'custody'].includes(key) && input?.[key] ? (
                    <input type="hidden" key={key} name={key} value={String(input[key])} />
                  ) : null
                }
                if (isAccount || (options && (isProvider || isInstance))) {
                  if (
                    isProvider &&
                    key === 'balance_method' &&
                    !choices?.account_id?.some((a) => a.value === accountId && a.kind === 'api_key')
                  )
                    return null
                  if (
                    key === 'id' ||
                    (editing && (key === 'app' || (isAccount && ['kind', 'custody'].includes(key))))
                  ) {
                    return input?.[key] ? (
                      <input type="hidden" key={key} name={key} value={String(input[key])} />
                    ) : null
                  }
                  if (
                    isProvider &&
                    key === 'base_url' &&
                    choices?.protocol?.length === 1 &&
                    choices.protocol[0].value === 'native'
                  )
                    return null
                  if (key === 'api_key' && kind !== 'api_key') return null
                  if (key === 'nodes' && (custody !== 'hub' || kind !== 'api_key')) return null
                  if (isAccount && key === 'custody' && kind === 'native')
                    return <input key={key} type="hidden" name={key} value="local" />
                }
                return (
                  <Field
                    key={
                      isProvider && ['protocol', 'balance_method', 'account_id', 'base_url'].includes(key)
                        ? JSON.stringify([key, app, key === 'account_id' ? '' : accountId])
                        : isAccount && ['kind', 'custody', 'api_key', 'nodes'].includes(key)
                          ? JSON.stringify([key, app, key === 'kind' ? '' : kind, key === 'api_key' ? custody : ''])
                          : key
                    }
                    name={key}
                    field={
                      needsKey && key === 'api_key'
                        ? { ...field, description: '保存前请补充此账号的密钥。' }
                        : field
                    }
                    required={Boolean(
                      schema.required?.includes(key) ||
                      (needsKey && key === 'api_key') ||
                      (isProvider && key === 'base_url' && balance !== 'none'),
                    )}
                    initial={
                      key === 'kind' && isAccount
                        ? kind
                        : key === 'balance_method' && isProvider
                          ? balance
                          : key === 'custody' && isAccount
                            ? custody
                            : key === 'protocol' && choices?.protocol?.length === 1
                              ? choices.protocol[0].value
                              : input?.[key]
                    }
                    options={choices?.[key]}
                  />
                )
              })
            ))}
          {preview && !uncertain && (
            <div className="result-heading" role="status">
              <Badge status={capability.effect} />
              {busy && capability.id === 'telemetry.sync'
                ? '正在采集并写入账本，首次同步可能需要几十秒。'
                : continuing
                  ? '正在分段预演，尚未变更绑定。'
                  : blocked || !processorGrants
                    ? '预演未通过，操作已暂停。'
                    : '请核对以下变更，确认后执行。'}
            </div>
          )}
          {preview && !uncertain && !processorGrants && (
            <Notice>无法核对处理阶段与原文访问授权，请取消并在本机代理页面重新预览。</Notice>
          )}
          {preview && !uncertain && !!processorGrants?.length && (
            <FilterApproval items={processorGrants} approved={approved} onChange={setApproved} />
          )}
          {done && incomplete && (
            <Notice>
              {status === 'partial' ? '操作仅部分完成，请查看下方结果。' : '操作未完成，请查看下方结果。'}
            </Notice>
          )}
          {guidance && <Notice>{guidance}</Notice>}
          {done && !incomplete && !guidance && (
            <div className="result-heading success" role="status">
              <CircleCheck size={17} />
              {isRead ? '查询结果' : '操作已完成'}
            </div>
          )}
          {reply &&
            !unavailableCaller &&
            processorGrants &&
            (changeCaller && isPlan(reply.result) ? (
              <CallerReview plan={reply.result} />
            ) : archive ? (
              <ArchiveResult reply={reply} id={capability.id} />
            ) : capability.id === 'plugin.bind' || capability.id === 'plugin.unbind' ? (
              <BindingResult reply={reply} unbind={capability.id === 'plugin.unbind'} />
            ) : isLogin && done ? (
              <NativeLogin action={action} guide={reply.result} accountId={loginAccount} />
            ) : (
              <Result
                name={capability.id === 'proxy.configure' ? capability.id : undefined}
                value={reply.result}
                schema={capability.output_schema}
                view={capability.presentation}
              />
            ))}
        </div>
        <footer>
          {!done && !uncertain && (
            <button type="button" className="btn" onClick={onClose} disabled={busy}>
              取消
            </button>
          )}
          {done || uncertain ? (
            <button className="btn primary" type="button" onClick={onClose}>
              关闭窗口
            </button>
          ) : (
            <button
              className="btn primary"
              type="submit"
              disabled={busy || !node.online || !!blocked || unavailableCaller || pendingGrant}
              key={label}
            >
              {busy ? <LoaderCircle className="spin" size={15} /> : preview && <Check size={16} />}
              {label}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
